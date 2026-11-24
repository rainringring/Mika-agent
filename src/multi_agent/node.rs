//! 用统一接口抽象可执行节点，为具体 Agent 提供名称包装和工作流组合入口。

use async_trait::async_trait;

use crate::agent::{
    context::ExecutionContext,
    runtime::{Agent, AgentResult, push_user_message},
};

#[async_trait]
pub trait AgentNode: Send + Sync {
    fn name(&self) -> &str;
    async fn execute(
        &self,
        input: Option<String>,
        context: ExecutionContext,
    ) -> anyhow::Result<AgentResult>;
}

pub struct NamedAgent {
    name: String,
    agent: Agent,
}
impl NamedAgent {
    pub fn new(name: impl Into<String>, agent: Agent) -> Self {
        let name = name.into();
        Self {
            agent: agent.with_name(name.clone()),
            name,
        }
    }
}
#[async_trait]
impl AgentNode for NamedAgent {
    fn name(&self) -> &str {
        &self.name
    }
    async fn execute(
        &self,
        input: Option<String>,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult> {
        if let Some(input) = input {
            if context.session.state.contains_key("pending_tool_calls") {
                anyhow::bail!(
                    "resolve pending tool confirmations before adding a new user message"
                );
            }
            push_user_message(&mut context, &input);
        }
        self.agent.run_in_context(context).await
    }
}
