//! 为沙箱文件操作提供经过检查的相对路径类型，统一约束容器工作区内的目标。

use std::path::{Component, Path, PathBuf};

use crate::sandbox::SandboxError;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspacePath(PathBuf);

impl WorkspacePath {
    pub fn parse(raw: &str) -> Result<Self, SandboxError> {
        let invalid = || SandboxError::InvalidPath(raw.to_string());
        let p = Path::new(raw.strip_prefix("/workspace/").unwrap_or(raw));
        let p = if p.is_absolute() {
            p.strip_prefix("/workspace").map_err(|_| invalid())?
        } else {
            p
        };
        if p.as_os_str().is_empty() || p.components().any(|component| {
            !matches!(component, Component::Normal(name) if !name.to_string_lossy().contains(':'))
        }) {
            return Err(invalid());
        }
        Ok(Self(p.to_path_buf()))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
