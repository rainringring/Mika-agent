//! 把获准的宿主工具映射成沙箱里可调用的 Python 函数，并分发沙箱发来的工具请求。

use std::{collections::HashMap, sync::Arc};

use async_trait::async_trait;
use serde_json::{Value, json};

#[async_trait]
pub trait SandboxTool: Send + Sync {
    fn name(&self) -> &str;
    fn definition(&self) -> Value;
    async fn call(&self, args: Value) -> Result<Value, String>;
}

pub fn python_stub(tool: &dyn SandboxTool) -> String {
    let desc = tool.definition()["description"]
        .as_str()
        .unwrap_or("")
        .replace("\"\"\"", "'''")
        .replace('\\', "/");
    let name = tool.name();
    format!(
        "def {name}(**kwargs):\n   \"\"\"{desc}\"\"\"\n   return _call_tool(\"{name}\", kwargs)\n"
    )
}

pub fn sandbox_tools_prompt(tools: &[Arc<dyn SandboxTool>]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let defs: Vec<Value> = tools.iter().map(|t| t.definition()).collect();
    let json = serde_json::to_string_pretty(&defs).expect("serializable");
    format!(
        "\n\n## Sandbox-Executable Tools\nThe following functions are pre-registered in the sandbox \
         and can be called directly in your Python code (keyword arguments only):\n{json}"
    )
}

pub async fn dispatch(tools: &HashMap<String, Arc<dyn SandboxTool>>, msg: &Value) -> Value {
    let name = msg["name"].as_str().unwrap_or_default();
    match tools.get(name) {
        Some(tool) => match tool.call(msg["args"].clone()).await {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        },
        None => json!({"error": format!("unknown tool: {name}")}),
    }
}
