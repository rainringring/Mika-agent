use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, ensure};
use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::Value;

use super::{Workspace, is_reparse_point};
use crate::{agent::ExecutionContext, tool::Tool};

const MAX_FILE_BYTES: usize = 512 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    /// File path relative to the selected workspace, for example todo-list/index.html.
    file_path: String,
    /// Complete UTF-8 text to write.
    content: String,
    /// Explicit approval for replacing an existing ordinary file. Defaults to false.
    #[serde(default)]
    overwrite: bool,
}

pub struct WriteFileTool {
    workspace: Workspace,
}

impl WriteFileTool {
    pub fn new(workspace: Workspace) -> Self {
        Self { workspace }
    }
}

#[async_trait::async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "Create or explicitly overwrite a UTF-8 file in the user's selected workspace. Missing parent folders are created. Use this to deliver actual files, such as a runnable index.html. Requires user approval."
    }

    fn parameters(&self) -> Value {
        schema_for!(WriteArgs).to_value()
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn get_confirmation_message(&self, arguments: &Value) -> String {
        let Ok(args) = serde_json::from_value::<WriteArgs>(arguments.clone()) else {
            return "写入请求缺少有效的文件名或内容。".into();
        };
        let action = if args.overwrite {
            "写入或替换"
        } else {
            "创建"
        };
        format!(
            "将在所选工作区{action} {}（{} 字节）。\n\n{}",
            args.file_path,
            args.content.len(),
            args.content
        )
    }

    async fn execute(&self, args_json: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        let args: WriteArgs = serde_json::from_str(args_json)?;
        let workspace = self.workspace.clone();
        tokio::task::spawn_blocking(move || {
            write_file(&workspace, args).map_err(|error| {
                if error.chain().any(|cause| {
                    cause
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
                }) {
                    error
                        .context("Windows 拒绝写入所选工作区。请选择当前账号可写的文件夹，再试一次")
                } else {
                    error
                }
            })
        })
        .await?
    }
}

fn write_file(workspace: &Workspace, args: WriteArgs) -> anyhow::Result<String> {
    ensure!(
        args.content.len() <= MAX_FILE_BYTES,
        "单个文件最大为 512 KiB"
    );
    let path = Path::new(&args.file_path);
    let mut names = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(name) if valid_name(name) => names.push(name),
            Component::CurDir if names.is_empty() => {}
            _ => anyhow::bail!("请使用工作区内的相对文件路径"),
        }
    }
    let (file_name, parents) = names.split_last().context("请输入相对文件路径")?;
    let relative: PathBuf = names.iter().collect();
    workspace.check(&workspace.root.join(&relative))?;
    let mut directory = workspace.root.clone();
    check_directory(workspace, &directory)?;
    for name in parents {
        directory.push(name);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("无法创建目标的父目录"),
        }
        check_directory(workspace, &directory)?;
    }
    let destination = directory.join(file_name);
    match fs::symlink_metadata(&destination) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && !is_reparse_point(&metadata),
                "目标须为普通文件"
            );
            workspace.check(&destination.canonicalize()?)?;
            ensure!(args.overwrite, "文件已存在，请使用新名称或提交显式覆盖请求");
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
    temporary.write_all(args.content.as_bytes())?;
    temporary.as_file().sync_all()?;
    check_directory(workspace, &directory)?;
    if args.overwrite {
        temporary.persist(&destination)?;
    } else {
        temporary.persist_noclobber(&destination)?;
    }
    Ok(format!(
        "已写入工作区文件 {}（{} 字节）",
        relative.display(),
        args.content.len()
    ))
}

fn check_directory(workspace: &Workspace, path: &Path) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !is_reparse_point(&metadata),
        "写入路径不能经过链接或联接目录"
    );
    let resolved = path.canonicalize()?;
    workspace.check(&resolved)?;
    ensure!(
        resolved
            .strip_prefix(&workspace.root)?
            .components()
            .all(|part| { matches!(part, Component::Normal(name) if valid_name(name)) }),
        "写入目标包含受保护的目录"
    );
    Ok(())
}

fn valid_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    !reserved
        && !name.ends_with([' ', '.'])
        && !name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | '"' | ':' | '|' | '?' | '*' | '\\')
        })
        && !name.eq_ignore_ascii_case(".git")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_runnable_workspace_file_and_checks_overwrites() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = Workspace::new(root.path(), &[])?;
        let tool = WriteFileTool::new(workspace);
        let context =
            ExecutionContext::new(crate::session::model::Session::new("write".into(), None));
        let path = "todo/index.html";
        let args = |file_path: &str, content: &str, overwrite: bool| {
            serde_json::json!({
                "file_path": file_path, "content": content, "overwrite": overwrite,
            })
            .to_string()
        };
        assert!(tool.requires_confirmation());
        tool.execute(&args(path, "<button>新增任务</button>", false), &context)
            .await?;
        assert!(
            tool.execute(&args(path, "replacement", false), &context)
                .await
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(root.path().join(path))?,
            "<button>新增任务</button>"
        );
        tool.execute(&args(path, "replacement", true), &context)
            .await?;
        assert_eq!(fs::read_to_string(root.path().join(path))?, "replacement");
        for path in [
            "../outside.html",
            "nested/../../outside.html",
            "C:\\absolute.html",
            ".env",
            ".git/config",
            "NUL.txt",
            "index.html:stream",
        ] {
            assert!(
                tool.execute(&args(path, "blocked", true), &context)
                    .await
                    .is_err(),
                "{path}"
            );
        }
        assert!(!root.path().join("nested").exists());
        Ok(())
    }
}
