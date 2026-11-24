//! 检查可传入沙箱的宿主机文件，并把许可范围内的文件复制到沙箱工作区。

use anyhow::Context;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::AsyncReadExt;

use crate::{
    agent::ExecutionContext,
    sandbox::{CodeExecutor, WorkspacePath},
    tool::tool::Tool,
};

#[derive(Debug, Clone)]
pub struct UploadPolicy {
    pub allowed_root: PathBuf,
}

impl UploadPolicy {
    pub fn check(&self, local: &Path) -> Result<PathBuf, String> {
        let root = self
            .allowed_root
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let real = local
            .canonicalize()
            .map_err(|_| format!("Local file not found: {}", local.display()))?;
        if !real.starts_with(&root) {
            return Err(format!(
                "Path is outside the allowed upload root: {}",
                local.display()
            ));
        }
        if !real.is_file() {
            return Err(format!("Path is not a file: {}", local.display()));
        }
        Ok(real)
    }
}

#[derive(serde::Deserialize)]
struct Args {
    local_path: String,
    #[serde(default)]
    sandbox_path: Option<String>,
}

pub struct UploadFileTool {
    executor: Arc<dyn CodeExecutor>,
    policy: UploadPolicy,
}

impl UploadFileTool {
    pub fn new(executor: Arc<dyn CodeExecutor>, policy: UploadPolicy) -> Self {
        Self { executor, policy }
    }
}

#[async_trait]
impl Tool for UploadFileTool {
    fn name(&self) -> &str {
        "upload_file"
    }

    fn description(&self) -> &str {
        "Upload a local file into the sandbox workspace (/workspace). Only files under the configured upload folder are allowed."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "local_path": { "type": "string", "description": "Absolute path of the local file" },
                "sandbox_path": { "type": "string", "description": "Destination path under /workspace (optional, defaults to the file name)" }
            },
            "required": ["local_path"]
        })
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_str(args_json)?;
        let real = self
            .policy
            .check(Path::new(&args.local_path))
            .map_err(anyhow::Error::msg)?;
        let dest_raw = match &args.sandbox_path {
            Some(p) => p.clone(),
            None => real
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let dest = WorkspacePath::parse(&dest_raw)?;
        let limit = crate::application::MAX_ATTACHMENT_BYTES;
        let mut bytes = Vec::new();
        tokio::fs::File::open(&real)
            .await
            .context("打开上传源文件失败")?
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .await
            .context("读取上传源文件失败")?;
        anyhow::ensure!(bytes.len() as u64 <= limit, "单个沙箱导入文件最大 32 MiB");
        self.executor
            .write_file(&dest, &bytes)
            .await
            .context("写入沙箱工作目录失败")?;
        Ok(format!(
            "Successfully uploaded '{}' to '/workspace/{}'",
            args.local_path,
            dest.as_path().display()
        ))
    }

    fn requires_confirmation(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::UploadPolicy;

    #[test]
    fn upload_policy_accepts_only_files_inside_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file = root.path().join("input.txt");
        let other = outside.path().join("other.txt");
        std::fs::write(&file, b"hello").unwrap();
        std::fs::write(&other, b"outside").unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };

        assert_eq!(policy.check(&file).unwrap(), file.canonicalize().unwrap());
        assert!(policy.check(root.path()).is_err());
        assert!(policy.check(&other).is_err());
        assert!(policy.check(&root.path().join("missing")).is_err());
    }
}
