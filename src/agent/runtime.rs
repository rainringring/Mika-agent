//! 执行普通文本 Agent 循环。每次迭代整理模型输入，再处理回复、工具调用或流程转交。

mod act;
mod messages;
#[cfg(test)]
mod runtime_tests;
mod structured;

use self::{act::reject_mixed_final_answer, messages::strip_json_fence};
use async_openai::types::chat::{
    ChatCompletionMessageToolCalls, ChatCompletionTool, ChatCompletionTools,
    CreateChatCompletionRequestArgs, FunctionObjectArgs,
};
use backon::{ExponentialBuilder, Retryable};

use crate::{
    agent::{
        ContentItem, Event, ExecutionContext, ToolResultStatus,
        confirmation::{PendingToolCall, ToolConfirmation},
        context::TurnUpdate,
        llm_request::LlmRequest,
    },
    llm::stream::{
        OutputLimitReached, StreamedCompletion, request_body, stream_completion, validate_finish,
    },
    tool::final_answer::NAME as FINAL_ANSWER,
};

pub use super::model::{Agent, AgentResult, AgentStatus, StructuredAgentResult};

#[derive(Debug)]
pub struct StepLimitReached(pub u32);

impl std::fmt::Display for StepLimitReached {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Agent exceeded the maximum of {} steps without a final answer",
            self.0
        )
    }
}

impl std::error::Error for StepLimitReached {}

impl Agent {
    pub async fn run(
        &self,
        user_input: Option<&str>,
        session_id: &str,
        tool_confirmations: Option<Vec<ToolConfirmation>>,
    ) -> anyhow::Result<AgentResult> {
        let session = self.session_manager.get_or_creat(session_id, None).await?;
        let mut context = ExecutionContext::new(session);

        if user_input.is_some() && context.session.state.contains_key("pending_tool_calls") {
            anyhow::bail!("resolve pending tool confirmations before adding a new user message");
        }

        if let Some(input) = user_input {
            context.add_event(Event::new(
                context.execution_id.clone(),
                "user",
                vec![ContentItem::Message {
                    role: "user".to_string(),
                    content: input.to_string(),
                }],
            ));
        };

        if let Some(confirmations) = tool_confirmations {
            let value = serde_json::to_value(&confirmations)?;
            context
                .state_mut()
                .insert("tool_confirmations".to_string(), value);
        }

        self.run_in_context(context).await
    }

    /// Continue an existing conversation, retaining its events and state.
    pub async fn run_in_context(&self, context: ExecutionContext) -> anyhow::Result<AgentResult> {
        self.run_with_client(context, &crate::llm::client()).await
    }

    async fn run_with_client(
        &self,
        mut context: ExecutionContext,
        client: &async_openai::Client<async_openai::config::OpenAIConfig>,
    ) -> anyhow::Result<AgentResult> {
        context.current_step = context
            .state_mut()
            .remove("agent_pending_steps")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid pending step count"))?;
        context.final_result = None;

        let final_answer = self.toolbox.get(FINAL_ANSWER);

        let mut tools: Vec<_> = self.toolbox.values().collect();
        tools.sort_unstable_by(|left, right| left.name().cmp(right.name()));
        let mut tool_definitions: Vec<ChatCompletionTools> = tools
            .into_iter()
            .filter(|tool| tool.check_context(&context).is_ok())
            .filter_map(|t| match t.definition() {
                Ok(def) => Some(def),
                Err(e) => {
                    tracing::warn!("Skip tool {}, failed to get its definition: {e}", t.name());
                    None
                }
            })
            .collect();
        if !self.transfer_targets.is_empty() {
            let names: Vec<&str> = self
                .transfer_targets
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            let descriptions = self
                .transfer_targets
                .iter()
                .map(|(name, description)| format!("{name}: {description}"))
                .collect::<Vec<_>>()
                .join("\n");
            tool_definitions.push(ChatCompletionTools::Function(ChatCompletionTool { function: FunctionObjectArgs::default()
                .name("transfer_to_agent")
                .description(format!("Transfer this conversation to a specialist:\n{descriptions}"))
                .parameters(serde_json::json!({"type":"object","properties":{"agent_name":{"type":"string","enum":names}},"required":["agent_name"]}))
                .build()? }));
        }

        // 这项预算用于单次响应。遇到流式长度上限时，循环可以改用配置好的较大预算。
        let mut output_tokens = self.max_output_tokens;
        loop {
            // 工具等待审批时保存当前步骤并把控制权交回调用方。下一次带审批结果进入时再继续执行。
            if context.state_mut().contains_key("pending_tool_calls")
                && !context.state_mut().contains_key("tool_confirmations")
            {
                let pending_tool_calls =
                    serde_json::from_value(context.state_mut()["pending_tool_calls"].clone())?;
                let steps = context.current_step;
                context
                    .state_mut()
                    .insert("agent_pending_steps".into(), serde_json::json!(steps));
                return Ok(AgentResult {
                    output: None,
                    context,
                    status: AgentStatus::PendingConfirmation,
                    pending_tool_calls,
                });
            }
            if !context.state_mut().contains_key("pending_tool_calls")
                && context.state_mut().contains_key("agent_transfer_to")
            {
                return Ok(AgentResult {
                    output: None,
                    context,
                    status: AgentStatus::TransferRequested,
                    pending_tool_calls: vec![],
                });
            }
            context.notify(TurnUpdate::Step { agent: &self.name });
            self.resolve_confirmations(&mut context).await?;
            context.apply_queued_supplements();
            if context.state_mut().contains_key("agent_transfer_to") {
                return Ok(AgentResult {
                    output: None,
                    context,
                    status: AgentStatus::TransferRequested,
                    pending_tool_calls: vec![],
                });
            }
            if final_answer.is_none()
                && let Some(output) = self
                    .model_identity_reply(&context)
                    .or_else(|| self.completed_tool_receipt(&context))
            {
                context.add_event(Event::new(
                    context.execution_id.clone(),
                    self.name.clone(),
                    vec![ContentItem::Message {
                        role: "assistant".into(),
                        content: output.clone(),
                    }],
                ));
                return self.complete(context, output).await;
            }
            if context.current_step >= self.max_steps {
                self.session_manager.save(context.session.clone()).await?;
                return Err(StepLimitReached(self.max_steps).into());
            }
            // 直接工具调用、流式请求与普通请求最终汇入同一响应结构，后续统一处理用量、文本和工具调用。
            let StreamedCompletion {
                content,
                tool_calls,
                usage,
                reasoning,
            } = if let Some(call) = self.direct_tool_call(&context) {
                StreamedCompletion {
                    tool_calls: vec![call],
                    ..StreamedCompletion::default()
                }
            } else {
                let llm_request = self.prepare_llm_request(&mut context).await;
                let messages = self.build_messages(&llm_request)?;

                // 空 tools 数组有的服务端会拒绝，所以非空才设置
                let mut args = CreateChatCompletionRequestArgs::default();
                args.model(self.model.clone())
                    .messages(messages)
                    .max_tokens(output_tokens);
                if !tool_definitions.is_empty() {
                    args.tools(tool_definitions.clone());
                }
                let request: async_openai::types::chat::CreateChatCompletionRequest =
                    args.build()?;
                let request = request_body(
                    request,
                    context.observer.is_some(),
                    self.reasoning_effort,
                    context.session.state.get("tool_reasoning"),
                )?;

                if context.observer.is_some() {
                    let stream = stream_completion(
                        client,
                        request,
                        |delta| {
                            context.notify(TurnUpdate::Text {
                                agent: &self.name,
                                delta,
                            })
                        },
                        || context.notify(TurnUpdate::Reasoning { agent: &self.name }),
                        || context.notify(TurnUpdate::PreparingTool { agent: &self.name }),
                        || context.notify(TurnUpdate::FileWritePayload),
                        || context.notify(TurnUpdate::Retrying { agent: &self.name }),
                    );
                    let completion = tokio::select! {
                        biased;
                        event = context.next_supplement() => {
                            context.add_supplement(event);
                            output_tokens = self.max_output_tokens;
                            continue;
                        }
                        completion = stream => completion,
                    };
                    match completion {
                        Err(error)
                            if error.is::<OutputLimitReached>()
                                && self
                                    .expanded_output_tokens
                                    .is_some_and(|limit| limit > output_tokens) =>
                        {
                            context.notify(TurnUpdate::Retrying { agent: &self.name });
                            output_tokens = self.expanded_output_tokens.unwrap();
                            continue;
                        }
                        result => result?,
                    }
                } else {
                    let raw: serde_json::Value =
                        (|| async { client.chat().create_byot(&request).await })
                            .retry(ExponentialBuilder::default().with_max_times(3))
                            .await?;
                    let reasoning = raw["choices"][0]["message"]["reasoning_content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let response: async_openai::types::chat::CreateChatCompletionResponse =
                        serde_json::from_value(raw)?;
                    let choice = response
                        .choices
                        .into_iter()
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("No choices in response"))?;
                    let message = choice.message;
                    let tool_calls = message.tool_calls.unwrap_or_default();
                    validate_finish(choice.finish_reason, !tool_calls.is_empty())?;
                    StreamedCompletion {
                        content: message.content,
                        tool_calls,
                        usage: response.usage,
                        reasoning,
                    }
                }
            };
            if let Some(usage) = usage {
                context.usage.add(
                    usage.prompt_tokens,
                    usage.completion_tokens,
                    usage.total_tokens,
                );
            }
            if context.apply_queued_supplements() {
                output_tokens = self.max_output_tokens;
                continue;
            }

            if !tool_calls.is_empty() {
                if !reasoning.is_empty()
                    && let Some(ChatCompletionMessageToolCalls::Function(call)) = tool_calls.first()
                {
                    let values = context
                        .state_mut()
                        .entry("tool_reasoning".into())
                        .or_insert_with(|| serde_json::json!({}));
                    values[&call.id] = serde_json::Value::String(reasoning);
                }
                self.record_tool_calls(&mut context, &tool_calls);
                if final_answer.is_some() && reject_mixed_final_answer(&mut context, &tool_calls)? {
                    context.increment_step();
                    continue;
                }
                self.execute_tool_calls(&mut context, &tool_calls).await?;

                if let Some(raw_pending) = context.state_mut().get("pending_tool_calls").cloned() {
                    let pending_tool_calls: Vec<PendingToolCall> =
                        serde_json::from_value(raw_pending)?;
                    context.increment_step();
                    let steps = context.current_step;
                    context
                        .state_mut()
                        .insert("agent_pending_steps".into(), serde_json::json!(steps));
                    self.session_manager.save(context.session.clone()).await?;
                    return Ok(AgentResult {
                        output: None,
                        context,
                        status: AgentStatus::PendingConfirmation,
                        pending_tool_calls,
                    });
                }
                if context.apply_queued_supplements() {
                    context.increment_step();
                    continue;
                }
                if final_answer.is_some()
                    && let Some(output) = context.session.events.last().and_then(|event| {
                        event.content.iter().find_map(|item| match item {
                            ContentItem::ToolResult {
                                name,
                                status: ToolResultStatus::Success,
                                content,
                                ..
                            } if name == FINAL_ANSWER => Some(content.clone()),
                            _ => None,
                        })
                    })
                {
                    return self.complete(context, output).await;
                }
            } else {
                let content =
                    content.ok_or_else(|| anyhow::anyhow!("No content in final response"))?;
                anyhow::ensure!(!content.trim().is_empty(), "模型返回了空回复");
                let output = match final_answer {
                    Some(tool) => tool.execute(strip_json_fence(&content), &context).await?,
                    None => content.clone(),
                };

                context.add_event(Event::new(
                    context.execution_id.clone(),
                    self.name.clone(),
                    vec![ContentItem::Message {
                        role: "assistant".to_string(),
                        content,
                    }],
                ));
                return self.complete(context, output).await;
            }

            context.increment_step();
        }
    }

    async fn complete(
        &self,
        mut context: ExecutionContext,
        output: String,
    ) -> anyhow::Result<AgentResult> {
        context.final_result = Some(output.clone());
        // 先保存会话，再顺序等待完成回调，最后把执行结果交还给调用方。
        self.session_manager.save(context.session.clone()).await?;
        for callback in &self.after_run_callbacks {
            callback.call(&context).await;
        }
        Ok(AgentResult {
            output: Some(output),
            context,
            status: AgentStatus::Complete,
            pending_tool_calls: vec![],
        })
    }

    async fn resolve_confirmations(&self, context: &mut ExecutionContext) -> anyhow::Result<()> {
        if context.state_mut().contains_key("pending_tool_calls")
            && context.state_mut().contains_key("tool_confirmations")
        {
            let raw_pending = context.state_mut().remove("pending_tool_calls").unwrap();
            let raw_confirmations = context.state_mut().remove("tool_confirmations").unwrap();
            let confirmation_results = self
                .process_confirmations(context, raw_pending, raw_confirmations)
                .await?;

            if !confirmation_results.is_empty() {
                context.add_event(Event::new(
                    context.execution_id.clone(),
                    "tool",
                    confirmation_results,
                ));
            }
        }
        Ok(())
    }

    async fn prepare_llm_request(&self, context: &mut ExecutionContext) -> LlmRequest {
        let mut request = LlmRequest {
            instructions: Vec::new(),
            contents: context
                .session
                .events
                .iter()
                // 把每条 Event 的内容克隆到同一列表，前置回调就能独立整理本次请求。
                .flat_map(|ev| ev.content.iter().cloned())
                .collect(),
        };

        for cb in &self.before_llm_callbacks {
            cb.call(context, &mut request).await;
        }

        request
    }
}

pub fn push_user_message(context: &mut ExecutionContext, text: &str) {
    if !text.is_empty() {
        let user_event = Event::new(
            context.execution_id.clone(),
            "user",
            vec![ContentItem::Message {
                role: "user".to_owned(),
                content: text.to_owned(),
            }],
        );
        context.add_event(user_event);
    }
}
