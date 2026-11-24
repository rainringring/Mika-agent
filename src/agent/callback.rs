//! 为工具执行前后和 Agent 完成后定义扩展接口，由运行时按注册顺序调用。

#[path = "callback/before_llm_callback/context_optimizer.rs"]
pub mod context_optimizer;
#[path = "callback/after_tool_callback/search_compressor.rs"]
pub mod search_compressor;
use serde_json::Value;

use crate::agent::{ExecutionContext, ToolResultStatus};

#[derive(Debug, Clone, Copy)]
pub struct ToolCallView<'a> {
    pub tool_call_id: &'a str,
    pub name: &'a str,
    pub arguments: &'a Value,
}

// 前置回调可读取调用参数。返回 Some 时，运行时用该文本作为工具结果。
#[async_trait::async_trait]
pub trait BeforeToolCallback: Send + Sync {
    async fn call(&self, context: &ExecutionContext, tool_call: ToolCallView<'_>)
    -> Option<String>;
}

// 后置回调接收当前结果。返回 Some 可替换状态和内容，供后续回调及会话记录使用。
#[async_trait::async_trait]
pub trait AfterToolCallback: Send + Sync {
    async fn call(
        &self,
        context: &ExecutionContext,
        tool_call_id: &str,
        tool_name: &str,
        status: ToolResultStatus,
        content: &str,
    ) -> Option<(ToolResultStatus, String)>;
}

// 完成回调借用执行上下文，可以读取最终答复和历史来做记忆提取等收尾工作。
#[async_trait::async_trait]
pub trait AfterRunCallback: Send + Sync {
    async fn call(&self, context: &ExecutionContext);
}

#[path = "callback/before_llm_callback/memory_injection.rs"]
pub mod memory_injection;

// Stage-oriented paths matching the upstream layout; the flat paths remain available.
pub mod before_llm_callback {
    pub use super::{context_optimizer, memory_injection};
    pub use crate::agent::llm_request::BeforeLlmCallback;
}
pub mod before_tool_callback {
    pub use super::{BeforeToolCallback, ToolCallView};
}
pub mod after_tool_callback {
    pub use super::{AfterToolCallback, search_compressor};
}
