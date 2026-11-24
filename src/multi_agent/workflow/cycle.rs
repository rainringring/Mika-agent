//! 反复运行同一个节点，按停止条件或轮数上限结束，并向上层交还暂停状态。

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    agent::{
        context::ExecutionContext,
        runtime::{AgentResult, AgentStatus},
    },
    multi_agent::AgentNode,
};

pub type StopCondition = dyn Fn(&AgentResult, usize) -> bool + Send + Sync;

pub struct LoopWorkflow {
    pub name: String,
    pub node: Arc<dyn AgentNode>,
    pub max_iterations: usize,
    pub stop: Arc<StopCondition>,
}
#[async_trait]
impl AgentNode for LoopWorkflow {
    fn name(&self) -> &str {
        &self.name
    }
    async fn execute(
        &self,
        mut input: Option<String>,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult> {
        if self.max_iterations == 0 {
            anyhow::bail!("max_iterations must be positive");
        }
        let key = format!("workflow:{}:iteration", self.name);
        let start = context
            .state_mut()
            .remove(&key)
            .and_then(|v| v.as_u64())
            .unwrap_or(1) as usize;
        if start == 0 || start > self.max_iterations {
            anyhow::bail!("invalid loop resume iteration");
        }
        for i in start..=self.max_iterations {
            let mut result = self.node.execute(input.take(), context).await?;
            if result.status != AgentStatus::Complete {
                result.context.state_mut().insert(key, serde_json::json!(i));
                return Ok(result);
            }
            if (self.stop)(&result, i) || i == self.max_iterations {
                return Ok(result);
            }
            input = result.output;
            context = result.context;
        }
        unreachable!()
    }
}
