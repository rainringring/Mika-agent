//! 定义会话记录的存储格式。普通消息、工具调用和工具结果共用一条按时间排列的事件历史。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

// JSON 的 type 字段由 Serde 写入，用来区分正文、工具请求和工具结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentItem {
    #[serde(rename = "message")]
    Message { role: String, content: String },

    #[serde(rename = "tool_call")]
    ToolCall(ToolCall),

    #[serde(rename = "tool_result")]
    ToolResult {
        tool_call_id: String,
        name: String,
        status: ToolResultStatus,
        content: String,
    },
}

// 同一个 tool_call_id 将工具请求、审批选择和最终结果关联起来。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool_call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultStatus {
    Success,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub execution_id: String,
    pub timestamp: i64,
    pub author: String,
    pub content: Vec<ContentItem>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supplemental: bool,
}

impl Event {
    pub fn new(
        execution_id: impl Into<String>,
        author: impl Into<String>,
        content: Vec<ContentItem>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            execution_id: execution_id.into(),
            timestamp: chrono::Utc::now().timestamp(),
            author: author.into(),
            content,
            supplemental: false,
        }
    }

    pub fn supplement(text: String) -> Self {
        let mut event = Self::new(
            "",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: text,
            }],
        );
        event.supplemental = true;
        event
    }
}
