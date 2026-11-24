//! 定义目录列表的参数和调用入口，将读取目录的任务交给对应实现。

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    agent::ExecutionContext,
    tools::{file_list::execute::list, tool::Tool},
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFileArgs {
    #[serde(default = "default_path")]
    pub path: String,
}

fn default_path() -> String {
    ".".to_string()
}

pub struct ListFileTool;

#[async_trait::async_trait]
impl Tool for ListFileTool {
    fn name(&self) -> &str {
        "list_files"
    }

    fn description(&self) -> &str {
        "List files and directories at a given path, directories listed first."
    }

    fn parameters(&self) -> Value {
        serde_json::to_value(schemars::schema_for!(ListFileArgs))
            .expect("schema is always serializable")
    }

    async fn execute(
        &self,
        args_json: &str,
        _content: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: ListFileArgs = serde_json::from_str(args_json)?;
        match list(&args.path) {
            Ok(listing) => Ok(listing),
            Err(err) => Ok(format!("Err: {err}")),
        }
    }
}
