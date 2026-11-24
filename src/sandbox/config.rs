//! 从环境变量解析代码执行模式、工作区和可选目录，使读取配置的逻辑可独立测试。

use std::path::PathBuf;

pub const CODE_EXECUTION_ENV: &str = "CODE_EXECUTION";
pub const SANDBOX_WORKSPACE_ENV: &str = "SANDBOX_WORKSPACE";
pub const UPLOAD_ROOT_ENV: &str = "UPLOAD_ROOT";
pub const SKILLS_DIR_ENV: &str = "SKILLS_DIR";

#[derive(Debug, Clone, PartialEq)]
pub struct CodeExecutionSettings {
    pub workspace: PathBuf,
    pub upload_root: Option<PathBuf>,
    pub skills_dir: Option<PathBuf>,
}

pub fn settings_from(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<CodeExecutionSettings>, String> {
    match get(CODE_EXECUTION_ENV).as_deref().map(str::trim) {
        None | Some("") | Some("off") | Some("disable") => Ok(None),
        Some("podman") => Ok(Some(CodeExecutionSettings {
            workspace: PathBuf::from(
                get(SANDBOX_WORKSPACE_ENV).unwrap_or_else(|| "./workspace".to_string()),
            ),
            upload_root: get(UPLOAD_ROOT_ENV).map(PathBuf::from),
            skills_dir: get(SKILLS_DIR_ENV).map(PathBuf::from),
        })),
        Some(other) => Err(format!(
            "unsupported {CODE_EXECUTION_ENV} value: {other} (expected podman or off)"
        )),
    }
}
