use std::sync::Arc;

use crate::{agent::ExecutionContext, sandbox::CodeExecutor, tool::tool::Tool};
use async_trait::async_trait;
use serde_json::{Value, json};

#[derive(serde::Deserialize)]
struct Args {
    code: String,
}

pub struct ExecutePythonTool {
    executor: Arc<dyn CodeExecutor>,
}

impl ExecutePythonTool {
    pub fn new(executor: Arc<dyn CodeExecutor>) -> Self {
        Self { executor }
    }
}

#[async_trait]
impl Tool for ExecutePythonTool {
    fn name(&self) -> &str {
        "execute_python"
    }

    fn description(&self) -> &str {
        "Execute Python code in a sandboxed container. Variables and functions persist between calls. Return stdout, stderr, the value of the last expression, and any error."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"code": {"type": "string", "description": "Python source to run"}},
            "required": ["code"]
        })
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_str(args_json)?;
        let result = self.executor.run_python(&args.code).await?;
        if result.error.is_some() {
            anyhow::bail!("{}", result.to_json());
        }
        Ok(result.to_json())
    }

    fn requires_confirmation(&self) -> bool {
        true
    }
}
