//! 把 Mika 的内部历史转换成模型接口要的角色消息，并合并相邻的工具调用。

use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
    ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestToolMessageArgs,
    ChatCompletionRequestUserMessageArgs, FunctionCall,
};

use super::Agent;
use crate::agent::{ContentItem, ExecutionContext, event::ToolCall, llm_request::LlmRequest};

impl Agent {
    pub(super) fn build_messages(
        &self,
        request: &LlmRequest,
    ) -> anyhow::Result<Vec<ChatCompletionRequestMessage>> {
        let mut messages = Vec::new();

        let model_id = serde_json::to_string(&self.model)?;
        let mut system = format!(
            "你是 Mika 中的 Agent。此请求实际使用的 API 模型 ID 为 {model_id}。+             用户问你正在使用什么模型时，报告此 ID。它可能是服务端的别名，+             服务商、架构和版本等信息需要独立证据。"
        );
        if let Some(instructions) = &self.instructions {
            system.push_str("\n\n");
            system.push_str(instructions);
        }
        messages.push(
            ChatCompletionRequestSystemMessageArgs::default()
                .content(system)
                .build()?
                .into(),
        );

        for extra_instruction in &request.instructions {
            messages.push(
                ChatCompletionRequestSystemMessageArgs::default()
                    .content(extra_instruction.as_str())
                    .build()?
                    .into(),
            );
        }

        let mut previous_was_tool_call = false;
        for item in &request.contents {
            match item {
                ContentItem::Message { role, content } => {
                    previous_was_tool_call = false;
                    let message: ChatCompletionRequestMessage = if role == "user" {
                        ChatCompletionRequestUserMessageArgs::default()
                            .content(content.clone())
                            .build()?
                            .into()
                    } else {
                        ChatCompletionRequestAssistantMessageArgs::default()
                            .content(content.clone())
                            .build()?
                            .into()
                    };
                    messages.push(message);
                }
                ContentItem::ToolCall(ToolCall {
                    tool_call_id,
                    name,
                    arguments,
                }) => {
                    let tool_call =
                        ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
                            id: tool_call_id.clone(),
                            function: FunctionCall {
                                name: name.clone(),
                                // 模型协议把工具参数装在字符串字段中，这里将内部的 JSON 值序列化为文本。
                                arguments: arguments.to_string(),
                            },
                        });

                    // 连续的工具调用属于同一条 assistant 消息。遇到正文或工具结果时会重新开始分组。
                    if previous_was_tool_call {
                        let Some(ChatCompletionRequestMessage::Assistant(last)) =
                            messages.last_mut()
                        else {
                            anyhow::bail!("invalid tool call grouping");
                        };
                        last.tool_calls.get_or_insert_with(Vec::new).push(tool_call);
                    } else {
                        messages.push(
                            ChatCompletionRequestAssistantMessageArgs::default()
                                .tool_calls(vec![tool_call])
                                .build()?
                                .into(),
                        );
                    }
                    previous_was_tool_call = true;
                }

                ContentItem::ToolResult {
                    tool_call_id,
                    content,
                    ..
                } => {
                    previous_was_tool_call = false;
                    messages.push(
                        ChatCompletionRequestToolMessageArgs::default()
                            .tool_call_id(tool_call_id.clone())
                            .content(content.clone())
                            .build()?
                            .into(),
                    );
                }
            }
        }
        Ok(messages)
    }

    pub(super) fn model_identity_reply(&self, context: &ExecutionContext) -> Option<String> {
        let event = context.session.events.last()?;
        let [ContentItem::Message { role, content }] = event.content.as_slice() else {
            return None;
        };
        if role != "user" || event.supplemental {
            return None;
        }
        let text = content.trim();
        let text = text.strip_prefix("请问").unwrap_or(text);
        let question = text.trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '?' | '？' | '.' | '。' | ',' | '，')
        });
        matches!(
            question.to_ascii_lowercase().as_str(),
            "你是谁"
                | "你是什么模型"
                | "你是什么大模型"
                | "你用的是什么模型"
                | "你用的哪个模型"
                | "你使用的是什么模型"
                | "你使用的模型是什么"
                | "当前是什么模型"
                | "当前使用的模型是什么"
                | "what model are you"
                | "what model are you using"
                | "which model are you using"
        )
        .then(|| {
            format!(
                "我是 Mika。当前会话配置的 API 模型 ID 是「{}」。",
                self.model
            )
        })
    }
}

pub(super) fn strip_json_fence(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|inner| inner.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(text)
}
