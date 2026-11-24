//! 定义所有 Agent 工具共用的接口，包括模型可见的描述、运行入口与确认流程。

use anyhow::Ok;
use async_openai::types::chat::{ChatCompletionTool, ChatCompletionTools, FunctionObjectArgs};
use serde_json::Value;

use crate::agent::ExecutionContext;

// 一个工具用名称和 JSON Schema 告诉模型怎样调用，并用 execute 承接通过确认的执行请求。
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;

    fn description(&self) -> &str;

    fn parameters(&self) -> Value;

    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String>;

    fn check_context(&self, _context: &ExecutionContext) -> anyhow::Result<()> {
        Ok(())
    }

    /// Use the normal tool approval flow for an explicit request the tool can parse locally.
    fn direct_arguments(&self, _context: &ExecutionContext) -> Option<Value> {
        None
    }

    /// Return a final receipt when this success fulfills the current request on its own.
    fn completion_receipt(
        &self,
        _arguments: &Value,
        _context: &ExecutionContext,
    ) -> Option<String> {
        None
    }

    fn requires_confirmation(&self) -> bool {
        false
    }

    fn requires_confirmation_for(&self, _arguments: &Value) -> bool {
        self.requires_confirmation()
    }

    fn confirmation_message_template(&self) -> &str {
        "The agent wants to execute '{name}' with arguments: {arguments}. Do you approve?"
    }

    fn get_confirmation_message(&self, arguments: &Value) -> String {
        self.confirmation_message_template()
            .replace("{name}", self.name())
            .replace("{arguments}", &arguments.to_string())
    }

    /// Resolve the details the user will approve before entering the confirmation flow.
    async fn prepare_confirmation(
        &self,
        arguments: Value,
        _context: &ExecutionContext,
    ) -> anyhow::Result<(Value, String)> {
        let message = self.get_confirmation_message(&arguments);
        Ok((arguments, message))
    }

    fn definition(&self) -> anyhow::Result<ChatCompletionTools> {
        let function = FunctionObjectArgs::default()
            .name(self.name())
            .description(self.description())
            .parameters(self.parameters())
            .build()
            .map_err(|e| {
                anyhow::anyhow!("Failed to build tool definition for {}: {e}", self.name())
            })?;

        Ok(ChatCompletionTools::Function(ChatCompletionTool {
            function,
        }))
    }
}
