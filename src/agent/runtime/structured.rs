//! 运行需要返回指定 Rust 类型的 Agent。使用 final_answer 工具及 JSON 解析完成结构化输出。

use async_openai::types::chat::{
    ChatCompletionMessageToolCalls, ChatCompletionToolChoiceOption, ChatCompletionTools,
    CreateChatCompletionRequestArgs, ToolChoiceOptions,
};
use backon::{ExponentialBuilder, Retryable};

use super::{
    Agent, AgentStatus, StructuredAgentResult, act::reject_mixed_final_answer,
    messages::strip_json_fence,
};
use crate::{
    agent::{ContentItem, Event, ExecutionContext, ToolResultStatus},
    tool::{
        final_answer::{FinalAnswerTool, NAME as FINAL_ANSWER},
        tool::Tool,
    },
};

impl Agent {
    pub async fn run_structured<T>(
        &self,
        user_input: &str,
        session_id: &str,
    ) -> anyhow::Result<StructuredAgentResult<T>>
    where
        T: schemars::JsonSchema + serde::de::DeserializeOwned,
    {
        let session = self.session_manager.get_or_creat(session_id, None).await?;
        let mut context = ExecutionContext::new(session);

        context.add_event(Event::new(
            context.execution_id.clone(),
            "user",
            vec![ContentItem::Message {
                role: "user".to_string(),
                content: user_input.to_string(),
            }],
        ));

        self.run_structured_in_context(context).await
    }

    /// Resume a structured run using the returned context and any tool confirmations.
    pub async fn run_structured_in_context<T>(
        &self,
        mut context: ExecutionContext,
    ) -> anyhow::Result<StructuredAgentResult<T>>
    where
        T: schemars::JsonSchema + serde::de::DeserializeOwned,
    {
        context.current_step = context
            .state_mut()
            .remove("agent_pending_steps")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid pending step count"))?;
        context.final_result = None;

        let client = crate::llm::client();

        let mut tool_definitions: Vec<ChatCompletionTools> = self
            .toolbox
            .values()
            .filter(|tool| tool.check_context(&context).is_ok())
            .filter(|tool| tool.name() != FINAL_ANSWER)
            .filter_map(|t| match t.definition() {
                Ok(def) => Some(def),
                Err(e) => {
                    tracing::warn!("Skip tool {}, failed to get its definition: {e}", t.name());
                    None
                }
            })
            .collect();

        tool_definitions.push(FinalAnswerTool::<T>::new().definition()?);

        loop {
            if context.state_mut().contains_key("pending_tool_calls")
                && !context.state_mut().contains_key("tool_confirmations")
            {
                let pending_tool_calls =
                    serde_json::from_value(context.state_mut()["pending_tool_calls"].clone())?;
                let steps = context.current_step;
                context
                    .state_mut()
                    .insert("agent_pending_steps".into(), serde_json::json!(steps));
                return Ok(StructuredAgentResult {
                    output: None,
                    context,
                    status: AgentStatus::PendingConfirmation,
                    pending_tool_calls,
                });
            }
            self.resolve_confirmations(&mut context).await?;
            if context.current_step >= self.max_steps {
                self.session_manager.save(context.session.clone()).await?;
                anyhow::bail!(
                    "Agent exceeded the maximum of {} steps without a final answer",
                    self.max_steps
                );
            }
            let llm_request = self.prepare_llm_request(&mut context).await;
            let messages = self.build_messages(&llm_request)?;

            let request = CreateChatCompletionRequestArgs::default()
                .model(self.model.clone())
                .messages(messages)
                .tools(tool_definitions.clone())
                .tool_choice(ChatCompletionToolChoiceOption::Mode(
                    ToolChoiceOptions::Auto,
                ))
                .max_tokens(8192u32)
                .build()?;

            let response = (|| async { client.chat().create(request.clone()).await })
                .retry(ExponentialBuilder::default().with_max_times(3))
                .await?;

            if let Some(usage) = &response.usage {
                context.usage.add(
                    usage.prompt_tokens,
                    usage.completion_tokens,
                    usage.total_tokens,
                );
            }

            let message = response
                .choices
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("No choices in response"))?
                .message;

            let tool_calls = match message.tool_calls.filter(|calls| !calls.is_empty()) {
                Some(calls) => calls,
                None => {
                    let raw = message.content.ok_or_else(|| {
                        anyhow::anyhow!("Model returned neither a tool call nor structured content")
                    })?;
                    let content = strip_json_fence(&raw);
                    let parsed: T = serde_json::from_str(content)
                        .map_err(|e| anyhow::anyhow!("invalid structured response: {e}"))?;
                    context.add_event(Event::new(
                        context.execution_id.clone(),
                        self.name.clone(),
                        vec![ContentItem::Message {
                            role: "assistant".into(),
                            content: raw.clone(),
                        }],
                    ));
                    context.final_result = Some(content.to_owned());
                    self.session_manager.save(context.session.clone()).await?;
                    for cb in &self.after_run_callbacks {
                        cb.call(&context).await;
                    }
                    return Ok(StructuredAgentResult {
                        output: Some(parsed),
                        context,
                        status: AgentStatus::Complete,
                        pending_tool_calls: vec![],
                    });
                }
            };

            self.record_tool_calls(&mut context, &tool_calls);

            let final_call = tool_calls.iter().find_map(|tool_call| match tool_call {
                ChatCompletionMessageToolCalls::Function(f) if f.function.name == FINAL_ANSWER => {
                    Some(f)
                }
                _ => None,
            });

            if reject_mixed_final_answer(&mut context, &tool_calls)? {
                context.increment_step();
                continue;
            }

            if let Some(final_call) = final_call {
                let raw_arguments = final_call.function.arguments.clone();
                let parsed: T = serde_json::from_str(&raw_arguments)?;

                context.add_event(Event::new(
                    context.execution_id.clone(),
                    "tool",
                    vec![ContentItem::ToolResult {
                        tool_call_id: final_call.id.clone(),
                        name: FINAL_ANSWER.to_owned(),
                        status: ToolResultStatus::Success,
                        content: raw_arguments.clone(),
                    }],
                ));
                context.final_result = Some(raw_arguments);
                self.session_manager.save(context.session.clone()).await?;
                for cb in &self.after_run_callbacks {
                    cb.call(&context).await;
                }
                return Ok(StructuredAgentResult {
                    output: Some(parsed),
                    context,
                    status: AgentStatus::Complete,
                    pending_tool_calls: vec![],
                });
            }
            self.execute_tool_calls(&mut context, &tool_calls).await?;
            if let Some(raw_pending) = context.state_mut().get("pending_tool_calls").cloned() {
                let pending_tool_calls = serde_json::from_value(raw_pending)?;
                context.increment_step();
                let steps = context.current_step;
                context
                    .state_mut()
                    .insert("agent_pending_steps".into(), serde_json::json!(steps));
                self.session_manager.save(context.session.clone()).await?;
                return Ok(StructuredAgentResult {
                    output: None,
                    context,
                    status: AgentStatus::PendingConfirmation,
                    pending_tool_calls,
                });
            }
            context.increment_step();
        }
    }
}
