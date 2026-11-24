//! 实现工作区文件写入、沙箱产物导出和附件导入，集中处理落盘前的检查。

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

use super::{Workspace, is_reparse_point, undo};
use crate::sandbox::{CodeExecutor, WorkspacePath};
use crate::{
    agent::ExecutionContext,
    application::file_intent::{
        chat_only, check_html_rendering, latest_user_request, standalone_html_receipt_target,
    },
    tool::Tool,
};
use std::sync::Arc;

const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_ATTACHMENT_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_ATTACHMENTS_BYTES: u64 = 96 * 1024 * 1024;

fn check_write_context(context: &ExecutionContext) -> anyhow::Result<()> {
    ensure!(
        !latest_user_request(context).is_some_and(chat_only),
        "当前请求是对话讨论，请在回复中继续分析或提供代码示例。"
    );
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    sandbox_path: String,
    file_path: String,
    #[serde(default)]
    overwrite: bool,
}

struct WorkspaceExport {
    workspace: Workspace,
    executor: Arc<dyn CodeExecutor>,
}

pub(crate) fn workspace_export(
    workspace: Workspace,
    executor: Arc<dyn CodeExecutor>,
) -> Box<dyn Tool> {
    Box::new(WorkspaceExport {
        workspace,
        executor,
    })
}

#[async_trait::async_trait]
impl Tool for WorkspaceExport {
    fn name(&self) -> &str {
        "export_sandbox_file"
    }

    fn description(&self) -> &str {
        "Export a sandbox artifact to the selected project. Supports UTF-8 text up to 1 MiB and PNG, JPEG, GIF, WebP, MP4 or WebM up to 32 MiB. The file bytes stay local. Workspace policy controls confirmation. Set overwrite only when intentionally replacing an existing file."
    }

    fn parameters(&self) -> Value {
        schema_for!(ExportArgs).to_value()
    }

    fn check_context(&self, context: &ExecutionContext) -> anyhow::Result<()> {
        check_write_context(context)
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn get_confirmation_message(&self, arguments: &Value) -> String {
        match serde_json::from_value::<ExportArgs>(arguments.clone()) {
            Ok(args) => format!(
                "从沙箱导出 {} 到工作区的 {}。{}",
                args.sandbox_path,
                args.file_path,
                if args.overwrite {
                    "允许覆盖同名文件。"
                } else {
                    "保留已有的同名文件。"
                }
            ),
            Err(_) => "导出请求缺少有效的路径。".into(),
        }
    }

    async fn execute(&self, args: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        let args: ExportArgs = serde_json::from_str(args)?;
        let source = WorkspacePath::parse(&args.sandbox_path)?;
        ensure!(
            source
                .as_path()
                .components()
                .all(|part| matches!(part, Component::Normal(name) if valid_name(name))),
            "沙箱文件名无效"
        );
        let format = MediaFormat::from_path(Path::new(&args.file_path));
        ensure!(
            format == MediaFormat::from_path(source.as_path()),
            "沙箱源文件和导出文件的媒体格式须一致"
        );
        let limit = if format.is_some() {
            MAX_MEDIA_BYTES
        } else {
            MAX_FILE_BYTES as u64
        };
        let content = self.executor.read_artifact(&source, limit).await?;
        if let Some(format) = format {
            ensure!(format.has_signature(&content), "文件内容与媒体扩展名不匹配");
        } else {
            let html_or_text =
                std::str::from_utf8(&content).context("仅支持 UTF-8 文本和列出的图片或视频格式")?;
            if let Some(request) = latest_user_request(context) {
                check_html_rendering(request, Path::new(&args.file_path), html_or_text)?;
            }
        }
        let workspace = self.workspace.clone();
        tokio::task::spawn_blocking(move || {
            write_bytes(&workspace, &args.file_path, &content, args.overwrite)
        })
        .await?
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Mp4,
    Webm,
}

impl MediaFormat {
    fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            "mp4" => Some(Self::Mp4),
            "webm" => Some(Self::Webm),
            _ => None,
        }
    }

    fn has_signature(self, bytes: &[u8]) -> bool {
        match self {
            Self::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            Self::Jpeg => bytes.starts_with(b"\xff\xd8\xff"),
            Self::Gif => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            Self::Webp => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
            Self::Mp4 => bytes.get(4..8) == Some(b"ftyp"),
            Self::Webm => bytes.starts_with(b"\x1a\x45\xdf\xa3"),
        }
    }
}

pub(super) fn import_attachments(
    workspace: &Workspace,
    sources: &[PathBuf],
    protected: &[PathBuf],
) -> anyhow::Result<Vec<(String, String)>> {
    ensure!(sources.len() <= 8, "每次最多选择 8 个附件");
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    check_directory(workspace, &workspace.root)?;
    let batch = tempfile::Builder::new()
        .prefix("agent-attachments-")
        .tempdir_in(&workspace.root)?;
    let folder = batch
        .path()
        .file_name()
        .context("无法分配附件目录")?
        .to_string_lossy();
    let mut files = Vec::new();
    let mut total = 0;
    for source in sources {
        let name = source
            .file_name()
            .filter(|name| valid_name(name))
            .context("附件文件名无效")?;
        let canonical = source.canonicalize()?;
        ensure!(
            !protected.iter().any(|dir| canonical.starts_with(dir))
                && !canonical.components().any(super::is_private_config),
            "不能导入受保护的配置文件"
        );
        let extension = canonical
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            matches!(
                extension.as_str(),
                "txt"
                    | "md"
                    | "csv"
                    | "tsv"
                    | "json"
                    | "xml"
                    | "html"
                    | "pdf"
                    | "docx"
                    | "xlsx"
                    | "xls"
                    | "xlsb"
                    | "ods"
                    | "zip"
            ),
            "不支持此附件格式：{}",
            name.to_string_lossy()
        );
        let metadata = fs::symlink_metadata(source)?;
        ensure!(
            metadata.is_file() && !is_reparse_point(&metadata),
            "请选择普通文件"
        );
        ensure!(
            metadata.len() <= MAX_ATTACHMENT_BYTES,
            "单个附件最大 32 MiB"
        );
        let relative = PathBuf::from(folder.as_ref()).join(name);
        workspace.check(&workspace.root.join(&relative))?;
        let mut source = std::io::Read::take(fs::File::open(canonical)?, MAX_ATTACHMENT_BYTES + 1);
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(batch.path().join(name))
            .context("无法复制附件，所选文件名可能重复")?;
        let copied = io::copy(&mut source, &mut output)?;
        ensure!(copied <= MAX_ATTACHMENT_BYTES, "单个附件最大 32 MiB");
        total += copied;
        ensure!(total <= MAX_ATTACHMENTS_BYTES, "附件合计最大 96 MiB");
        files.push((
            name.to_string_lossy().into_owned(),
            relative.to_string_lossy().replace('\\', "/"),
        ));
    }
    let _ = batch.keep();
    Ok(files)
}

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
        "Create or overwrite a UTF-8 file when the user asks to change workspace files or deliver an actual file. Code snippets and algorithm discussions can be answered in chat. Missing parent folders are created. Approval depends on the workspace permission mode."
    }

    fn parameters(&self) -> Value {
        schema_for!(WriteArgs).to_value()
    }

    fn check_context(&self, context: &ExecutionContext) -> anyhow::Result<()> {
        check_write_context(context)
    }

    fn completion_receipt(&self, arguments: &Value, context: &ExecutionContext) -> Option<String> {
        let expected = standalone_html_receipt_target(latest_user_request(context)?)?;
        let path = arguments["file_path"].as_str()?;
        let expected_path = self.workspace.resolve(&expected, false).ok()?;
        if self.workspace.resolve(path, false).ok()? != expected_path || !expected_path.is_file() {
            return None;
        }
        let html = arguments["content"].as_str()?.trim().to_ascii_lowercase();
        if !(html.starts_with("<!doctype html") || html.starts_with("<html"))
            || !html.ends_with("</html>")
        {
            return None;
        }
        Some(format!(
            "已写入工作区文件 `{path}`。可通过成品回执打开所在目录。"
        ))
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

    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        let args: WriteArgs = serde_json::from_str(args_json)?;
        ensure!(args.content.len() <= MAX_FILE_BYTES, "单个文件最大为 1 MiB");
        if let Some(request) = latest_user_request(context) {
            check_html_rendering(request, Path::new(&args.file_path), &args.content)?;
        }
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
        MediaFormat::from_path(Path::new(&args.file_path)).is_none(),
        "图片或视频需要由沙箱生成，再用 export_sandbox_file 导出"
    );
    write_bytes(
        workspace,
        &args.file_path,
        args.content.as_bytes(),
        args.overwrite,
    )
}

fn write_bytes(
    workspace: &Workspace,
    file_path: &str,
    content: &[u8],
    overwrite: bool,
) -> anyhow::Result<String> {
    let path = Path::new(file_path);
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
    let target = workspace.root.join(&relative);
    workspace.check(&target)?;
    if workspace.undo_db.is_some() {
        undo::write(workspace, &target, content, overwrite)?;
        return Ok(format!(
            "已写入工作区文件 {}（{} 字节）",
            relative.display(),
            content.len()
        ));
    }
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
            ensure!(overwrite, "文件已存在，请使用新名称或提交显式覆盖请求");
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    persist(workspace, &destination, content, overwrite)?;
    Ok(format!(
        "已写入工作区文件 {}（{} 字节）",
        relative.display(),
        content.len()
    ))
}

pub(super) fn persist(
    workspace: &Workspace,
    destination: &Path,
    content: &[u8],
    overwrite: bool,
) -> anyhow::Result<()> {
    persist_checked(workspace, destination, content, overwrite, || Ok(()))
}

// 先完整写入同目录临时文件，提交到目标路径前再次校验工作区和调用方条件。
pub(super) fn persist_checked(
    workspace: &Workspace,
    destination: &Path,
    content: &[u8],
    overwrite: bool,
    check: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let directory = destination.parent().context("目标缺少父目录")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(content)?;
    temporary.as_file().sync_all()?;
    check_directory(workspace, directory)?;
    check()?;
    if overwrite {
        temporary.persist(destination)?;
    } else {
        temporary.persist_noclobber(destination)?;
    }
    Ok(())
}

pub(super) fn check_directory(workspace: &Workspace, path: &Path) -> anyhow::Result<()> {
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

pub(super) fn valid_name(name: &OsStr) -> bool {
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
    use crate::agent::ContentItem;

    #[test]
    fn writes_cannot_escape_the_workspace_or_touch_protected_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(root.path(), &[]).unwrap();
        assert!(write_bytes(&workspace, "../outside.png", b"test", true).is_err());
        assert!(write_bytes(&workspace, ".env", b"test", true).is_err());
    }

    #[tokio::test]
    async fn invalid_html_overwrite_preserves_the_existing_file() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let tool = WriteFileTool::new(Workspace::new(root.path(), &[])?);
        let path = root.path().join("index.html");
        fs::write(&path, "<p>original</p>")?;
        let mut context =
            ExecutionContext::new(crate::session::model::Session::new("html".into(), None));
        context.add_event(crate::agent::Event::new(
            "test",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: "更新 index.html。不要使用 2D Canvas。".into(),
            }],
        ));
        let args = |content: &str| {
            serde_json::json!({"file_path":"index.html","content":content,"overwrite":true})
                .to_string()
        };
        let wrong = args("<script>canvas.getContext('2d')</script>");
        let error = tool.execute(&wrong, &context).await.unwrap_err();
        assert!(error.to_string().contains("getContext('2d')"));
        assert_eq!(fs::read_to_string(&path)?, "<p>original</p>");
        let fixed = "<script>canvas.getContext('webgl2')</script>";
        tool.execute(&args(fixed), &context).await?;
        assert_eq!(fs::read_to_string(&path)?, fixed);
        Ok(())
    }

    #[tokio::test]
    async fn receipt_checks_the_actual_destination_and_keeps_validation_tasks_open()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let tool = WriteFileTool::new(Workspace::new(root.path(), &[])?);
        let mut context =
            ExecutionContext::new(crate::session::model::Session::new("receipt".into(), None));
        let request = |message: &str| {
            crate::agent::Event::new(
                "test",
                "user",
                vec![ContentItem::Message {
                    role: "user".into(),
                    content: message.into(),
                }],
            )
        };
        context.add_event(request("请生成单文件 HTML，保存为 todo.html。"));
        let arguments = serde_json::json!({
            "file_path": "todo.html", "content": "<!doctype html><html><title>Todo</title></html>"
        });
        assert!(tool.completion_receipt(&arguments, &context).is_none());
        tool.execute(&arguments.to_string(), &context).await?;
        assert!(tool.completion_receipt(&arguments, &context).is_some());
        let incomplete = serde_json::json!({"file_path":"todo.html","content":"<html><p>partial"});
        assert!(tool.completion_receipt(&incomplete, &context).is_none());
        context.add_event(request(
            "生成单文件 HTML，保存为 todo.html。执行后验证页面。",
        ));
        assert!(tool.completion_receipt(&arguments, &context).is_none());
        Ok(())
    }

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
