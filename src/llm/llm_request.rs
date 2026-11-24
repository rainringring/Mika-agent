//! 定义发送模型请求前的内部数据和回调接口，供运行时收集附加指令与会话内容。

use crate::agent::{ContentItem, ExecutionContext};

// 这是模型请求转换前的内部表示。instructions 存附加指令，contents 存按顺序展开的会话内容。
#[derive(Debug, Clone, Default)]
pub struct LlmRequest {
    pub instructions: Vec<String>,
    pub contents: Vec<ContentItem>,
}

impl LlmRequest {
    pub fn append_instruction(&mut self, instruction: impl Into<String>) {
        self.instructions.push(instruction.into());
    }
}

// 回调可以可变借用执行上下文和请求，例如压缩模型输入或注入检索出的记忆。
#[async_trait::async_trait]
pub trait BeforeLlmCallback: Send + Sync {
    async fn call(&self, context: &mut ExecutionContext, request: &mut LlmRequest);
}
