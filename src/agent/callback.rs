#[path = "callback/before_tool_callback/approval.rs"]
pub mod approval;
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

#[async_trait::async_trait]
pub trait BeforeToolCallback: Send + Sync {
    async fn call(&self, context: &ExecutionContext, tool_call: ToolCallView<'_>)
    -> Option<String>;
}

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

#[async_trait::async_trait]
pub trait AfterRunCallback: Send + Sync {
    async fn call(&self, context: &ExecutionContext);
}

#[path = "callback/before_llm_callback/memory_injection.rs"]
pub mod memory_injection;

// Stage-oriented paths matching the upstream layout; the flat paths remain available.
pub mod before_llm_callback {
    pub use crate::agent::llm_request::BeforeLlmCallback;
    pub use super::{context_optimizer, memory_injection};
}
pub mod before_tool_callback {
    pub use super::{approval, BeforeToolCallback, ToolCallView};
}
pub mod after_tool_callback {
    pub use super::{search_compressor, AfterToolCallback};
}
