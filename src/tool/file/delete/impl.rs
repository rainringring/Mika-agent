//! 实现删除文件工具的参数、确认提示和执行逻辑。桌面环境可通过工作区包装接管落盘。

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::agent::ExecutionContext;
use crate::tools::tool::Tool;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteFileArgs {
    #[serde(default = "default_file_path")]
    pub file_path: String,
}

fn default_file_path() -> String {
    ".".to_string()
}

pub struct DeleteFileTool;

#[async_trait::async_trait]
impl Tool for DeleteFileTool {
    fn name(&self) -> &str {
        "delete_files"
    }

    fn description(&self) -> &str {
        "Deletes a file. This action cannot be undone"
    }

    fn parameters(&self) -> Value {
        serde_json::to_value(schemars::schema_for!(DeleteFileArgs))
            .expect("schema is always serializable")
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        args_json: &str,
        _content: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: DeleteFileArgs = serde_json::from_str(args_json)?;
        tracing::info!("Attempting to delete; {}", args.file_path);
        match std::fs::remove_file(&args.file_path) {
            Ok(()) => {
                tracing::info!("Delete: {}", args.file_path);
                Ok(format!("File {} has been deleted.", args.file_path))
            }
            Err(err) => {
                tracing::error!("Failed to delete {}: {err}", args.file_path);
                Err(anyhow::anyhow!(
                    "Failed to delete {}: {err}",
                    args.file_path
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_deletion_requires_confirmation() {
        assert!(DeleteFileTool.requires_confirmation());
    }
}
