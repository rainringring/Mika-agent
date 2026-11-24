//! 为并行节点复制起始上下文，执行后合并新增事件和各分支新增的用量。

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    agent::{
        context::ExecutionContext,
        runtime::{AgentResult, AgentStatus, push_user_message},
    },
    multi_agent::AgentNode,
};

pub struct ParallelWorkflow {
    pub name: String,
    pub nodes: Vec<Arc<dyn AgentNode>>,
}
#[async_trait]
impl AgentNode for ParallelWorkflow {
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
        if let Some(input) = input {
            push_user_message(&mut context, &input);
        }
        // 以起始事件数和用量为基线，汇总每条分支新增的数据，避免多次计入共享历史。
        let base_len = context.session.events.len();
        let results = futures::future::try_join_all(
            self.nodes
                .iter()
                .map(|node| node.execute(None, context.clone())),
        )
        .await?;
        let base_usage = context.usage;
        let mut outputs = Vec::new();
        for (node, result) in self.nodes.iter().zip(results) {
            if result.status != AgentStatus::Complete {
                anyhow::bail!(
                    "parallel node {} requires confirmation; resume is not supported",
                    node.name()
                );
            }
            context.usage.add(
                result
                    .context
                    .usage
                    .prompt_tokens
                    .saturating_sub(base_usage.prompt_tokens),
                result
                    .context
                    .usage
                    .completion_tokens
                    .saturating_sub(base_usage.completion_tokens),
                result
                    .context
                    .usage
                    .total_tokens
                    .saturating_sub(base_usage.total_tokens),
            );
            if result.context.session.events.len() < base_len
                || !context.session.events[..base_len]
                    .iter()
                    .zip(&result.context.session.events[..base_len])
                    .all(|(left, right)| left.id == right.id)
            {
                anyhow::bail!("parallel node {} changed shared history", node.name());
            }
            context
                .session
                .events
                .extend(result.context.session.events.into_iter().skip(base_len));
            outputs.push(format!(
                "[{}]\n{}",
                node.name(),
                result.output.unwrap_or_default()
            ));
        }
        let output = outputs.join("\n\n");
        Ok(AgentResult {
            output: Some(output),
            context,
            status: AgentStatus::Complete,
            pending_tool_calls: vec![],
        })
    }
}
