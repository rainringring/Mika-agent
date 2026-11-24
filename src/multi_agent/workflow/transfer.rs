//! 根据 Agent 请求的目标名称转交控制权，限制跳转次数并保存续跑位置。

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    agent::{
        context::ExecutionContext,
        runtime::{AgentResult, AgentStatus},
    },
    multi_agent::AgentNode,
};

/// Routes control between named nodes. Nodes must be configured with the same allowed targets.
pub struct TransferWorkflow {
    pub name: String,
    pub entry: String,
    pub nodes: Vec<Arc<dyn AgentNode>>,
    pub max_transfers: usize,
}
#[async_trait]
impl AgentNode for TransferWorkflow {
    fn name(&self) -> &str {
        &self.name
    }
    async fn execute(
        &self,
        mut input: Option<String>,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult> {
        let mut names = std::collections::HashSet::new();
        for node in &self.nodes {
            if node.name().trim().is_empty() || !names.insert(node.name()) {
                anyhow::bail!("transfer workflow requires unique, non-empty agent names");
            }
        }
        if !names.contains(self.entry.as_str()) {
            anyhow::bail!("transfer workflow entry '{}' is not registered", self.entry);
        }
        // 在会话状态里为工作流保存当前节点和转交次数，让审批后的续跑从暂停位置接上。
        let active_key = format!("workflow:{}:active", self.name);
        let count_key = format!("workflow:{}:transfers", self.name);
        let mut active = context
            .state_mut()
            .remove(&active_key)
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| self.entry.clone());
        let mut count = context
            .state_mut()
            .remove(&count_key)
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        loop {
            let node = self
                .nodes
                .iter()
                .find(|node| node.name() == active)
                .ok_or_else(|| anyhow::anyhow!("unknown agent: {active}"))?;
            let mut result = node.execute(input.take(), context).await?;
            match result.status {
                AgentStatus::Complete => return Ok(result),
                AgentStatus::PendingConfirmation => {
                    result
                        .context
                        .state_mut()
                        .insert(active_key, serde_json::json!(active));
                    result
                        .context
                        .state_mut()
                        .insert(count_key, serde_json::json!(count));
                    return Ok(result);
                }
                AgentStatus::TransferRequested => {
                    count += 1;
                    if count > self.max_transfers {
                        anyhow::bail!("transfer limit exceeded");
                    }
                    active = result
                        .context
                        .state_mut()
                        .remove("agent_transfer_to")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .ok_or_else(|| anyhow::anyhow!("transfer target missing"))?;
                    let history_key = format!("workflow:{}:history", self.name);
                    let history = result
                        .context
                        .state_mut()
                        .entry(history_key)
                        .or_insert_with(|| serde_json::json!([]));
                    history
                        .as_array_mut()
                        .ok_or_else(|| anyhow::anyhow!("invalid transfer history"))?
                        .push(serde_json::json!(active));
                    tracing::info!(workflow = %self.name, target = %active, count, "agent handoff");
                    context = result.context;
                }
            }
        }
    }
}
