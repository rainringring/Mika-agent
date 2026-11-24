//! 定义 Agent 的配置、运行状态和返回值，并提供链式配置方法。

use std::sync::Arc;

use crate::{
    agent::{
        ExecutionContext,
        callback::{AfterRunCallback, AfterToolCallback, BeforeToolCallback},
        confirmation::PendingToolCall,
        llm_request::BeforeLlmCallback,
    },
    session::manager::{InMemorySessionManager, SessionManager},
    tool::ToolBox,
};

// 状态由运行时返回给调用方，调用方据此决定收尾、等待确认或转交给另一个 Agent。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Complete,
    PendingConfirmation,
    TransferRequested,
}

#[derive(Debug)]
pub struct AgentResult {
    pub output: Option<String>,
    pub context: ExecutionContext,
    pub status: AgentStatus,
    pub pending_tool_calls: Vec<PendingToolCall>,
}

#[derive(Debug)]
pub struct StructuredAgentResult<T> {
    pub output: Option<T>,
    pub context: ExecutionContext,
    pub status: AgentStatus,
    pub pending_tool_calls: Vec<PendingToolCall>,
}

// Agent 持有可复用的配置与服务。每轮执行的步骤、事件和用量保存在 ExecutionContext。
pub struct Agent {
    pub(super) name: String,
    pub(super) after_run_callbacks: Vec<Arc<dyn AfterRunCallback>>,
    pub(super) model: String,
    pub(super) instructions: Option<String>,
    pub(super) toolbox: Arc<ToolBox>,
    pub(super) max_steps: u32,
    pub(super) max_output_tokens: u32,
    pub(super) expanded_output_tokens: Option<u32>,
    pub(super) reasoning_effort: Option<&'static str>,
    pub(super) before_tool_callbacks: Vec<Arc<dyn BeforeToolCallback>>,
    pub(super) after_tool_callbacks: Vec<Arc<dyn AfterToolCallback>>,
    pub(super) before_llm_callbacks: Vec<Arc<dyn BeforeLlmCallback>>,
    pub(super) session_manager: Box<dyn SessionManager>,
    pub(super) transfer_targets: Vec<(String, String)>,
}

impl Agent {
    pub fn new(
        model: impl Into<String>,
        instructions: Option<impl Into<String>>,
        toolbox: Arc<ToolBox>,
    ) -> Self {
        Self {
            name: "agent".into(),
            after_run_callbacks: Vec::new(),
            model: model.into(),
            instructions: instructions.map(Into::into),
            toolbox,
            max_steps: 10,
            max_output_tokens: 2048,
            expanded_output_tokens: None,
            reasoning_effort: None,
            before_tool_callbacks: Vec::new(),
            after_tool_callbacks: Vec::new(),
            before_llm_callbacks: Vec::new(),
            session_manager: Box::new(InMemorySessionManager::new()),
            transfer_targets: Vec::new(),
        }
    }

    pub fn with_after_run_callback(mut self, callback: Arc<dyn AfterRunCallback>) -> Self {
        self.after_run_callbacks.push(callback);
        self
    }

    pub fn with_max_steps(mut self, max_steps: u32) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub fn with_max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = tokens;
        self
    }

    pub fn with_output_retry(mut self, tokens: u32) -> Self {
        self.expanded_output_tokens = Some(tokens);
        self
    }

    pub fn with_reasoning_effort(mut self, effort: Option<&'static str>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Expose a bounded set of named handoff targets to this agent.
    pub fn with_transfer_targets(mut self, targets: Vec<(String, String)>) -> Self {
        self.transfer_targets = targets;
        self
    }

    pub fn with_before_tool_callback(mut self, callback: Arc<dyn BeforeToolCallback>) -> Self {
        self.before_tool_callbacks.push(callback);
        self
    }

    pub fn with_after_tool_callback(mut self, callback: Arc<dyn AfterToolCallback>) -> Self {
        self.after_tool_callbacks.push(callback);
        self
    }

    pub fn with_before_llm_callback(mut self, callback: Arc<dyn BeforeLlmCallback>) -> Self {
        self.before_llm_callbacks.push(callback);
        self
    }

    pub fn with_session_manager(mut self, session_manager: impl SessionManager + 'static) -> Self {
        self.session_manager = Box::new(session_manager);
        self
    }
}
