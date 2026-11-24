//! 保留最近一段请求历史，按内容边界调整截取位置，维持工具调用和工具结果成对出现。

use crate::agent::{ContentItem, llm_request::LlmRequest};

use super::find_safe_start;

pub struct SlidingWindow {
    pub window_size: usize,
}

impl SlidingWindow {
    pub(super) fn trim(&self, request: &mut LlmRequest) {
        let mut users =
            request
                .contents
                .iter()
                .enumerate()
                .filter_map(|(index, item)| match item {
                    ContentItem::Message { role, .. } if role == "user" => Some(index),
                    _ => None,
                });
        let Some(first) = users.next() else { return };
        let tail = request
            .contents
            .len()
            .saturating_sub(self.window_size.max(1));
        let start = find_safe_start(
            &request.contents,
            users.next_back().map_or(tail, |last| last.min(tail)),
        );
        if start > first + 1 {
            request.contents.drain(first + 1..start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ToolResultStatus, event::ToolCall};

    #[test]
    fn trim_retains_latest_user_and_associated_tool_call() {
        let message = |role: &str| ContentItem::Message {
            role: role.into(),
            content: "x".into(),
        };
        let mut request = LlmRequest {
            instructions: vec![],
            contents: vec![
                message("user"),
                message("assistant"),
                message("assistant"),
                message("user"),
                ContentItem::ToolCall(ToolCall {
                    tool_call_id: "t".into(),
                    name: "calculator".into(),
                    arguments: serde_json::json!({}),
                }),
                ContentItem::ToolResult {
                    tool_call_id: "t".into(),
                    name: "calculator".into(),
                    status: ToolResultStatus::Success,
                    content: "7".into(),
                },
            ],
        };
        SlidingWindow { window_size: 1 }.trim(&mut request);
        assert_eq!(request.contents.len(), 4);
        assert!(
            matches!(&request.contents[1], ContentItem::Message { role, .. } if role == "user")
        );
        assert!(
            matches!(&request.contents[2], ContentItem::ToolCall(call) if call.tool_call_id == "t")
        );
        assert!(
            matches!(&request.contents[3], ContentItem::ToolResult { tool_call_id, .. } if tool_call_id == "t")
        );
    }
}
