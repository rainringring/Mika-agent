//! 把 ZIP 解压暴露为 Agent 工具，定义参数和执行前的确认提示。

use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::Value;

use crate::agent::ExecutionContext;
use crate::tools::file_unzip::execute::unzip;
use crate::tools::tool::Tool;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnzipFileArgs {
    /// Path of the zip archive to extract.
    pub zip_path: String,

    /// Directory to extract into. Defaults to the archive path without its extension.
    #[serde(default)]
    pub extract_to: Option<String>,
}

pub struct UnzipFileTool;

#[async_trait::async_trait]
impl Tool for UnzipFileTool {
    fn name(&self) -> &str {
        "unzip_file"
    }

    fn description(&self) -> &str {
        "Extract a zip archive so its contents can be explored with list_files and read_file."
    }

    fn parameters(&self) -> Value {
        serde_json::to_value(schema_for!(UnzipFileArgs))
            .expect("Failed to serialize UnzipFileArgs schema")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: UnzipFileArgs = serde_json::from_str(args_json)?;
        match unzip(&args.zip_path, args.extract_to.as_deref()) {
            Ok(summary) => Ok(summary),
            Err(err) => Ok(format!("Error: {err}")),
        }
    }
}
