//! 用短摘要替换部分较早的工具负载，处理时关注成功写入回执、读取错误和来源等后续决策所需的数据。

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::agent::{ContentItem, ToolResultStatus, event::ToolCall, llm_request::LlmRequest};

const LARGE_TOOL_BODY_BYTES: usize = 2 * 1024;

pub(super) fn omit_completed_writes(request: &mut LlmRequest) {
    let mut completed = HashSet::new();
    for item in request.contents.iter_mut().rev() {
        match item {
            ContentItem::ToolResult {
                tool_call_id,
                name,
                status: ToolResultStatus::Success,
                ..
            } if name == "write_file" => {
                completed.insert(tool_call_id.as_str());
            }
            ContentItem::ToolCall(call)
                if call.name == "write_file" && completed.remove(call.tool_call_id.as_str()) =>
            {
                if let Some(content) = call.arguments.get_mut("content")
                    && let Some(bytes) = content.as_str().map(str::len)
                    && bytes >= LARGE_TOOL_BODY_BYTES
                {
                    *content = Value::String(format!(
                        "[{bytes} UTF-8 bytes saved successfully. Use read_file for relevant lines if needed.]"
                    ));
                }
            }
            _ => {}
        }
    }
}

pub struct Compaction {
    pub keep_recent: usize,
}

impl Compaction {
    pub fn apply(&self, request: &mut LlmRequest) {
        let protection_from = request.contents.len().saturating_sub(self.keep_recent);
        let mut call_args: HashMap<String, Value> = HashMap::new();

        for (idx, item) in request.contents.iter_mut().enumerate() {
            match item {
                ContentItem::ToolCall(ToolCall {
                    tool_call_id,
                    name,
                    arguments,
                }) => {
                    if matches!(name.as_str(), "read_file" | "web_search") {
                        call_args.insert(tool_call_id.clone(), arguments.clone());
                    }
                }
                ContentItem::ToolResult {
                    tool_call_id,
                    name,
                    content,
                    status: ToolResultStatus::Success,
                } => {
                    if idx >= protection_from || content.len() < LARGE_TOOL_BODY_BYTES {
                        continue;
                    }

                    let args = call_args.get(tool_call_id);
                    let replacement = match name.as_str() {
                        "read_file" => {
                            let path = args
                                .and_then(|a| a.get("file_path"))
                                .and_then(Value::as_str)
                                .unwrap_or("unknown");
                            Some(format!(
                                "File '{path}' was already read. Call read_file again if you need it"
                            ))
                        }
                        "web_search" => {
                            let query = args
                                .and_then(|a| a.get("query"))
                                .and_then(Value::as_str)
                                .unwrap_or("unknown");
                            compact_search(query, content)
                        }
                        _ => None,
                    };

                    if let Some(replacement) = replacement
                        && replacement.len() < content.len()
                    {
                        *content = replacement;
                    }
                }
                _ => {}
            }
        }
    }
}

fn compact_search(query: &str, content: &str) -> Option<String> {
    let response: Value = serde_json::from_str(content).ok()?;
    let results: Vec<_> = response["results"].as_array()?.iter()
        .filter_map(|item| {
            let url = item["url"].as_str()?;
            let title = item["title"].as_str().unwrap_or_default();
            let excerpt = item["content"].as_str().unwrap_or_default();
            Some(serde_json::json!({"url": url, "title": title, "content": excerpt.chars().take(180).collect::<String>()}))
        })
        .take(4)
        .collect();
    (!results.is_empty())
        .then(|| serde_json::json!({"query":query,"results":results,"compacted":true}).to_string())
}
