use std::path::{Component, Path, PathBuf};

use crate::sandbox::SandboxError;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspacePath(PathBuf);

impl WorkspacePath {
    pub fn parse(raw: &str) -> Result<Self, SandboxError> {
        let invalid = || SandboxError::InvalidPath(raw.to_string());
        let p = Path::new(raw);
        let p = if p.is_absolute() {
            p.strip_prefix("/workspace").map_err(|_| invalid())?
        } else {
            p
        };
        if p.as_os_str().is_empty() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(invalid());
        }
        Ok(Self(p.to_path_buf()))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}