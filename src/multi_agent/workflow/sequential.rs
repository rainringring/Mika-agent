//! 让节点按顺序接续同一执行上下文，并在需要审批或转交时向调用方返回。

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    agent::{
        context::ExecutionContext,
        runtime::{AgentResult, AgentStatus},
    },
    multi_agent::AgentNode,
};

pub struct SequentialWorkflow {
    pub name: String,
    pub nodes: Vec<Arc<dyn AgentNode>>,
}
#[async_trait]
impl AgentNode for SequentialWorkflow {
    fn name(&self) -> &str {
        &self.name
    }
    async fn execute(
        &self,
        input: Option<String>,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult> {
        if self.nodes.is_empty() {
            anyhow::bail!("workflow {} has no nodes", self.name);
        }
        let key = format!("workflow:{}:index", self.name);
        let start = context
            .state_mut()
            .remove(&key)
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        if start >= self.nodes.len() {
            anyhow::bail!("invalid workflow resume index");
        }
        let mut input = input;
        for (index, node) in self.nodes.iter().enumerate().skip(start) {
            let mut result = node.execute(input.take(), context).await?;
            if result.status != AgentStatus::Complete {
                result
                    .context
                    .state_mut()
                    .insert(key, serde_json::json!(index));
                return Ok(result);
            }
            context = result.context;
            input = result.output;
        }
        Ok(AgentResult {
            output: input,
            context,
            status: AgentStatus::Complete,
            pending_tool_calls: vec![],
        })
    }
}
