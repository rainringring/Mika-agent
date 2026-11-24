//! 将通过类型校验的 JSON 值标记为 Agent 的结构化最终回答。

use std::marker::PhantomData;

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{agent::ExecutionContext, tool::tool::Tool};

pub(crate) const NAME: &str = "final_answer";

/// Marks a validated JSON value as the last response of an Agent turn.
pub struct FinalAnswerTool<T>(PhantomData<fn() -> T>);

impl<T> FinalAnswerTool<T> {
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T> Default for FinalAnswerTool<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl<T: JsonSchema + DeserializeOwned> Tool for FinalAnswerTool<T> {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Return the final JSON answer. Call this tool alone after other tools finish."
    }

    fn parameters(&self) -> Value {
        schemars::schema_for!(T).to_value()
    }

    async fn execute(&self, args_json: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        serde_json::from_str::<T>(args_json)?;
        Ok(args_json.to_owned())
    }
}
