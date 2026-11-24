//! 依照当前问题查找相关长期记忆，把命中的记录作为补充指令加入模型请求。

use crate::{
    agent::{
        ContentItem, ExecutionContext,
        llm_request::{BeforeLlmCallback, LlmRequest},
    },
    memory::memory_manager::TaskMemoryManager,
    tools::memory_tool::RecallMemoryTool,
};
use std::sync::{Arc, Mutex};

pub struct MemoryInjectionCallback {
    manager: Arc<TaskMemoryManager>,
    cache: Mutex<Option<(String, Option<String>)>>,
}
impl MemoryInjectionCallback {
    pub fn new(manager: Arc<TaskMemoryManager>) -> Self {
        Self {
            manager,
            cache: Mutex::new(None),
        }
    }
}
#[async_trait::async_trait]
impl BeforeLlmCallback for MemoryInjectionCallback {
    async fn call(&self, context: &mut ExecutionContext, request: &mut LlmRequest) {
        let query = request.contents.iter().rev().find_map(|item| match item {
            ContentItem::Message { role, content } if role == "user" => Some(content.clone()),
            _ => None,
        });
        let Some(query) = query else { return };
        let cached = self.cache.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|(id, _)| id == &context.execution_id)
                .map(|(_, text)| text.clone())
        });
        let text = match cached {
            Some(text) => text,
            None => match self.manager.search(&query, 3).await {
                Ok(memories) => {
                    let text = (!memories.is_empty())
                        .then(|| RecallMemoryTool::format_memories(&memories));
                    if let Ok(mut guard) = self.cache.lock() {
                        *guard = Some((context.execution_id.clone(), text.clone()));
                    }
                    text
                }
                Err(err) => {
                    tracing::warn!("memory recall failed: {err}");
                    None
                }
            },
        };
        if let Some(text) = text {
            request.append_instruction(format!("以下是过去的相关记录，请参考并核实：\n<PAST_EXPERIENCES>\n{text}\n</PAST_EXPERIENCES>"));
        }
    }
}
