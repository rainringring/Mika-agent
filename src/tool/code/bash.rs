//! 接收 Bash 命令和执行参数，把运行交给代码执行器，再将退出状态及输出返回给 Agent。

use std::sync::Arc;

use crate::agent::ExecutionContext;
use crate::{
    sandbox::{CodeExecutor, CommandResult},
    tool::tool::Tool,
};
use async_trait::async_trait;
use serde_json::{Value, json};

#[derive(serde::Deserialize)]
struct Args {
    command: String,
}

pub fn format_command_result(r: &CommandResult) -> String {
    let mut parts = Vec::new();
    if !r.stdout.is_empty() {
        parts.push(format!("[stdout]\n{}", r.stdout));
    }
    if !r.stderr.is_empty() {
        parts.push(format!("[stderr]\n{}", r.stderr));
    }
    parts.push(format!("[exit_code] {}", r.exit_code));
    parts.join("\n\n")
}

pub struct BashTool {
    executor: Arc<dyn CodeExecutor>,
}

impl BashTool {
    pub fn new(executor: Arc<dyn CodeExecutor>) -> Self {
        Self { executor }
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash_tool"
    }

    fn description(&self) -> &str {
        "Execute a bash command in the sandboxed container. The workspace is at /workspace. Network access is usually disabled."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "command": { "type": "string", "description": "Bash command to run" } },
            "required": ["command"]
        })
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_str(args_json)?;
        let result = self.executor.run_bash(&args.command).await?;
        if result.exit_code != 0 {
            anyhow::bail!("{}", format_command_result(&result));
        }
        Ok(format_command_result(&result))
    }

    fn requires_confirmation(&self) -> bool {
        true
    }
}
