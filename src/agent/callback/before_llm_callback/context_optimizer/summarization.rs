//! 把较早内容整理成可注入模型请求的摘要，并管理摘要生成和复用所需的状态。

use anyhow::Ok;
use async_openai::types::chat::{
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
    CreateChatCompletionRequestArgs,
};
use serde_json::Value;

use crate::{
    agent::{ContentItem, ExecutionContext, event::ToolCall, llm_request::LlmRequest},
    callback::context_optimizer::find_safe_start,
};

const SUMMARIZATION_PROMPT: &str = "You are summarizing an AI agent's work-in-progress \
history. Given the execution history below, write a short, structured summary covering: \
1) key findings so far, 2) tools that were called, 3) what remains to be done. \
Be concise — a few sentences is enough.\n\nExecution history:\n{history}";

pub struct Summarization {
    pub model: String,
    pub keep_recent: usize,
}

impl Summarization {
    pub async fn apply(
        &self,
        context: &mut ExecutionContext,
        request: &mut LlmRequest,
    ) -> anyhow::Result<()> {
        if request.contents.len() <= self.keep_recent {
            return Ok(());
        }

        let user_idx = request
            .contents
            .iter()
            .position(|item| matches!(item, ContentItem::Message { role, .. } if role == "user"));
        let Some(user_idx) = user_idx else {
            return Ok(());
        };

        let last_summary_idx = context
            .state_mut()
            .get("last_summary_idx")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(user_idx);

        let latest_user = request
            .contents
            .iter()
            .rposition(|item| matches!(item, ContentItem::Message { role, .. } if role == "user"))
            .unwrap_or(user_idx);
        let keep_from = request.contents.len() - self.keep_recent;
        let keep_from = if latest_user > user_idx {
            keep_from.min(latest_user)
        } else {
            keep_from
        };
        let summary_end = find_safe_start(&request.contents, keep_from);
        let summary_start = last_summary_idx.saturating_add(1).max(user_idx + 1);
        let mut summary = context
            .state_mut()
            .get("context_summary")
            .and_then(Value::as_str)
            .map(str::to_string);
        let covered_end =
            if summary_end > summary_start || summary.is_none() && summary_end > user_idx + 1 {
                let start = if summary.is_some() {
                    summary_start
                } else {
                    user_idx + 1
                };
                let history_text = format_history(&request.contents[start..summary_end]);
                let chunk = self.generate_summary(&history_text).await?;
                anyhow::ensure!(!chunk.trim().is_empty(), "empty context summary");
                let full = summary.map_or_else(
                    || chunk.clone(),
                    |previous| format!("{previous}\n\n{chunk}"),
                );
                context.state_mut().insert(
                    "last_summary_idx".into(),
                    Value::from((summary_end - 1) as u64),
                );
                context
                    .state_mut()
                    .insert("context_summary".into(), Value::String(full.clone()));
                summary = Some(full);
                summary_end
            } else {
                summary_end.min(summary_start)
            };
        if let Some(summary) = summary
            && covered_end > user_idx + 1
        {
            request.append_instruction(format!("[Summary of earlier progress]\n{summary}"));
            request.contents.drain(user_idx + 1..covered_end);
        }

        Ok(())
    }

    async fn generate_summary(&self, history: &str) -> anyhow::Result<String> {
        let client = crate::llm::client();
        let request = CreateChatCompletionRequestArgs::default()
            .model(self.model.clone())
            .messages(vec![
                ChatCompletionRequestSystemMessageArgs::default()
                    .content(SUMMARIZATION_PROMPT.replace("{history}", history))
                    .build()?
                    .into(),
                ChatCompletionRequestUserMessageArgs::default()
                    .content("Please summarize")
                    .build()?
                    .into(),
            ])
            .max_tokens(512u32)
            .build()?;
        let response = client.chat().create(request).await?;
        Ok(response
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message.content)
            .unwrap_or_default())
    }
}

fn format_history(items: &[ContentItem]) -> String {
    items
        .iter()
        .map(|item| match item {
            ContentItem::Message { role, content } => {
                let preview: String = content.chars().take(500).collect();
                format!("[{role}]: {preview}")
            }
            ContentItem::ToolCall(ToolCall {
                name, arguments, ..
            }) => {
                format!("[tool call]: {name}({arguments})")
            }
            ContentItem::ToolResult { name, content, .. } => {
                let preview: String = content.chars().take(200).collect();
                format!("[tool result]: {name} -> {preview}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::model::Session;

    #[tokio::test]
    async fn reuses_cached_summary_without_trimming_latest_user_request() -> anyhow::Result<()> {
        let mut context = ExecutionContext::new(Session::new("summary".into(), None));
        context.state_mut().insert(
            "context_summary".into(),
            Value::String("已完成早期步骤".into()),
        );
        context
            .state_mut()
            .insert("last_summary_idx".into(), Value::from(2));
        let message = |role: &str, content: &str| ContentItem::Message {
            role: role.into(),
            content: content.into(),
        };
        let mut request = LlmRequest {
            instructions: Vec::new(),
            contents: vec![
                message("user", "最初问题"),
                message("assistant", "早期输出"),
                message("assistant", "另一段旧输出"),
                message("user", "现在请生成网页"),
                message("assistant", "新的步骤"),
            ],
        };
        let summary = Summarization {
            model: "unused".into(),
            keep_recent: 1,
        };
        summary.apply(&mut context, &mut request).await?;
        assert_eq!(request.contents.len(), 3);
        assert!(
            matches!(&request.contents[1], ContentItem::Message { content, .. } if content == "现在请生成网页")
        );
        assert!(request.instructions[0].contains("已完成早期步骤"));
        Ok(())
    }
}
