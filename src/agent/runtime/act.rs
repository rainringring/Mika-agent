use std::collections::HashMap;

use async_openai::types::chat::ChatCompletionMessageToolCalls;
use serde_json::Value;

use super::{Agent, FINAL_ANSWER};
use crate::agent::{
    ContentItem, Event, ExecutionContext, ToolResultStatus,
    callback::ToolCallView,
    confirmation::{PendingToolCall, ToolConfirmation},
    event::ToolCall,
};

impl Agent {
    pub(super) async fn process_confirmations(
        &self,
        context: &ExecutionContext,
        raw_pending: Value,
        raw_confirmations: Value,
    ) -> anyhow::Result<Vec<ContentItem>> {
        let pending_calls: Vec<PendingToolCall> = serde_json::from_value(raw_pending)?;
        let confirmations: Vec<ToolConfirmation> = serde_json::from_value(raw_confirmations)?;

        let confirmation_map: HashMap<String, ToolConfirmation> = confirmations
            .into_iter()
            .map(|c| (c.tool_call_id.clone(), c))
            .collect();

        let mut results = Vec::with_capacity(pending_calls.len());

        for pending in pending_calls {
            let tool_call_id = pending.tool_call.tool_call_id;
            let name = pending.tool_call.name;
            let confirmation = confirmation_map.get(&tool_call_id);

            let (mut status, mut content) = match confirmation {
                Some(c) if c.approved => {
                    let mut arguments = pending
                        .tool_call
                        .arguments
                        .as_object()
                        .cloned()
                        .unwrap_or_default();
                    if let Some(overrides) = &c.modified_arguments {
                        arguments.extend(overrides.clone());
                    }
                    let args_json = Value::Object(arguments).to_string();

                    match self.toolbox.get(&name) {
                        Some(tool) => match tool.execute(&args_json, context).await {
                            Ok(result) => (ToolResultStatus::Success, result),
                            Err(err) => (
                                ToolResultStatus::Error,
                                format!("Tool execution error: {err:#}"),
                            ),
                        },
                        None => (
                            ToolResultStatus::Error,
                            format!("Tool execution error: unknown tool {name}"),
                        ),
                    }
                }
                Some(c) => {
                    let reason = c
                        .reason
                        .clone()
                        .unwrap_or_else(|| "Tool execution was rejected by user.".to_string());
                    (ToolResultStatus::Error, reason)
                }
                None => (
                    ToolResultStatus::Error,
                    "Tool execution was not approved.".to_string(),
                ),
            };

            for callback in &self.after_tool_callbacks {
                if let Some((next_status, next_content)) = callback
                    .call(context, &tool_call_id, &name, status, &content)
                    .await
                {
                    status = next_status;
                    content = next_content;
                }
            }

            results.push(ContentItem::ToolResult {
                tool_call_id,
                name,
                status,
                content,
            });
        }

        Ok(results)
    }

    pub(super) fn record_tool_calls(
        &self,
        context: &mut ExecutionContext,
        tool_calls: &[ChatCompletionMessageToolCalls],
    ) {
        let mut call_items = Vec::new();
        for tool_call in tool_calls {
            if let ChatCompletionMessageToolCalls::Function(function_call) = tool_call {
                // 解析失败时保留原始字符串，避免把参数悄悄变成 null
                let arguments: serde_json::Value =
                    serde_json::from_str(&function_call.function.arguments).unwrap_or_else(|_| {
                        serde_json::Value::String(function_call.function.arguments.clone())
                    });
                call_items.push(ContentItem::ToolCall(ToolCall {
                    tool_call_id: function_call.id.clone(),
                    name: function_call.function.name.clone(),
                    arguments,
                }));
            }
        }
        context.add_event(Event::new(
            context.execution_id.clone(),
            self.name.clone(),
            call_items,
        ));
    }

    pub(super) async fn execute_tool_calls(
        &self,
        context: &mut ExecutionContext,
        tool_calls: &[ChatCompletionMessageToolCalls],
    ) -> anyhow::Result<()> {
        let mut result_items = Vec::new();
        let mut pending_tool_calls: Vec<PendingToolCall> = Vec::new();

        for tool_call in tool_calls {
            // custom tool 目前没有对应的回填逻辑，显式失败比让下一轮请求 400 更好
            let ChatCompletionMessageToolCalls::Function(function_call) = tool_call else {
                anyhow::bail!("模型返回了暂不支持的 custom tool call，本轮中止");
            };
            let function_name = &function_call.function.name;
            let arguments = &function_call.function.arguments;

            tracing::info!("Tool call: {function_name} ({arguments})");

            let arguments_value: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);

            if function_name == "transfer_to_agent" {
                let target = arguments_value.get("agent_name").and_then(Value::as_str);
                let valid =
                    target.is_some_and(|name| self.transfer_targets.iter().any(|(n, _)| n == name));
                let already = context.state_mut().contains_key("agent_transfer_to");
                let (status, content) = if valid && !already {
                    let name = target.unwrap().to_owned();
                    context
                        .state_mut()
                        .insert("agent_transfer_to".into(), Value::String(name.clone()));
                    (ToolResultStatus::Success, format!("Transferring to {name}"))
                } else {
                    (
                        ToolResultStatus::Error,
                        "Invalid or duplicate transfer target".to_owned(),
                    )
                };
                result_items.push(ContentItem::ToolResult {
                    tool_call_id: function_call.id.clone(),
                    name: function_name.clone(),
                    status,
                    content,
                });
                continue;
            }

            if let Some(tool) = self.toolbox.get(function_name)
                && tool.requires_confirmation()
            {
                tracing::info!("Tool call requires confirmation: {function_name}");
                pending_tool_calls.push(PendingToolCall {
                    confirmation_message: tool.get_confirmation_message(&arguments_value),
                    tool_call: ToolCall {
                        tool_call_id: function_call.id.clone(),
                        name: function_name.clone(),
                        arguments: arguments_value.clone(),
                    },
                });
                continue;
            }

            let view = ToolCallView {
                tool_call_id: &function_call.id,
                name: function_name,
                arguments: &arguments_value,
            };

            let mut short_circuited = None;
            for callback in &self.before_tool_callbacks {
                if let Some(result) = callback.call(context, view).await {
                    short_circuited = Some(result);
                    break;
                }
            }

            let (mut status, mut content) = match short_circuited {
                Some(result) => (ToolResultStatus::Success, result),
                None => match self.toolbox.get(function_name) {
                    Some(tool) => match tool.execute(arguments, context).await {
                        Ok(result) => {
                            tracing::info!("Tool result: {result}");
                            (ToolResultStatus::Success, result)
                        }
                        Err(err) => {
                            let msg = format!("Tool execution error: {err:#}");
                            tracing::error!("{msg}");
                            (ToolResultStatus::Error, msg)
                        }
                    },
                    None => {
                        let msg = format!("Tool execution error: unknown tool {function_name}");
                        tracing::error!("{msg}");
                        (ToolResultStatus::Error, msg)
                    }
                },
            };

            for callback in &self.after_tool_callbacks {
                if let Some((new_status, new_content)) = callback
                    .call(context, &function_call.id, function_name, status, &content)
                    .await
                {
                    status = new_status;
                    content = new_content;
                }
            }

            result_items.push(ContentItem::ToolResult {
                tool_call_id: function_call.id.clone(),
                name: function_name.clone(),
                status,
                content,
            });
        }

        if !pending_tool_calls.is_empty() {
            let value = serde_json::to_value(&pending_tool_calls).unwrap_or(Value::Null);
            context
                .state_mut()
                .insert("pending_tool_calls".to_string(), value);
        }

        // execution_id 不能从 &mut context 里 move 出来，要 clone
        context.add_event(Event::new(
            context.execution_id.clone(),
            "tool",
            result_items,
        ));

        Ok(())
    }
}

/// Keep every tool call paired with a result before asking the model to retry.
pub(super) fn reject_mixed_final_answer(
    context: &mut ExecutionContext,
    calls: &[ChatCompletionMessageToolCalls],
) -> anyhow::Result<bool> {
    if calls.len() <= 1 || !calls.iter().any(|call| {
        matches!(call, ChatCompletionMessageToolCalls::Function(call) if call.function.name == FINAL_ANSWER)
    }) {
        return Ok(false);
    }
    let mut results = Vec::with_capacity(calls.len());
    for call in calls {
        let ChatCompletionMessageToolCalls::Function(call) = call else {
            anyhow::bail!("unsupported custom tool call");
        };
        results.push(ContentItem::ToolResult {
            tool_call_id: call.id.clone(),
            name: call.function.name.clone(),
            status: ToolResultStatus::Error,
            content: "Call final_answer alone after all other tools have completed. No calls in this batch were executed.".into(),
        });
    }
    context.add_event(Event::new(context.execution_id.clone(), "tool", results));
    Ok(true)
}
