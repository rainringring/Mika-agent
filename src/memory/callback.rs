//! 在 Agent 完成后选取本轮事件，把它们交给长期记忆管理器提取与保存。

use super::memory_manager::TaskMemoryManager;
use crate::agent::{ExecutionContext, callback::AfterRunCallback};
use std::sync::Arc;
pub struct SaveMemoryCallback(pub Arc<TaskMemoryManager>);
#[async_trait::async_trait]
impl AfterRunCallback for SaveMemoryCallback {
    async fn call(&self, context: &ExecutionContext) {
        let events = &context.session.events;
        // 从最近一条用户消息开始提取记忆，输入包括该消息之后的工具操作和答复。
        let start = events.iter().rposition(|e| e.content.iter().any(|c| matches!(c, crate::agent::ContentItem::Message { role, .. } if role == "user"))).unwrap_or(0);
        if let Err(e) = self.0.save(&events[start..]).await {
            tracing::warn!("Memory save failed: {e}");
        }
    }
}
