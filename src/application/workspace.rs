//! 提供限制在所选工作区内的路径解析和工具包装，并统一暴露文件导入与撤回接口。

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, ensure};
use serde_json::Value;

use crate::{
    agent::ExecutionContext,
    tool::{Tool, ToolBox, file_unzip::execute::unzip_into_new_directory},
};

mod undo;
mod write;
pub use undo::UndoAction;
pub use write::WriteFileTool;
pub(crate) use write::workspace_export;
pub use write::{MAX_ATTACHMENT_BYTES, MAX_ATTACHMENTS_BYTES};

#[derive(Clone)]
pub struct Workspace {
    root: PathBuf,
    protected: Vec<PathBuf>,
    undo_db: Option<PathBuf>,
}

impl Workspace {
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub fn with_undo(mut self, directory: &Path) -> Self {
        self.undo_db = Some(directory.join("file-undo.sqlite"));
        self
    }

    pub fn latest_undo(&self) -> anyhow::Result<Option<UndoAction>> {
        undo::latest(self)
    }

    pub fn undo_file_operation(&self, expected_id: &str) -> anyhow::Result<()> {
        undo::revert(self, expected_id)
    }

    pub fn has_output_file(&self, path: &str) -> bool {
        self.output_directory(path).is_ok()
    }

    pub fn output_directory(&self, path: &str) -> anyhow::Result<PathBuf> {
        let file = self.resolve(path, false)?;
        ensure!(file.is_file(), "成品文件已移走或不存在");
        Ok(file.parent().context("成品文件没有所在目录")?.to_owned())
    }

    pub fn import_attachments(&self, sources: &[PathBuf]) -> anyhow::Result<Vec<(String, String)>> {
        write::import_attachments(self, sources, &self.protected)
    }

    pub fn has_attachment(&self, path: &str) -> bool {
        let mut parts = Path::new(path).components();
        matches!(parts.next(), Some(Component::Normal(folder)) if folder.to_string_lossy().starts_with("agent-attachments-"))
            && matches!(parts.next(), Some(Component::Normal(_)))
            && parts.next().is_none()
            && self.has_output_file(path)
    }

    pub fn attachment_bytes(&self, path: &str) -> Option<u64> {
        if !self.has_attachment(path) {
            return None;
        }
        let path = self.resolve(path, false).ok()?;
        fs::metadata(path).ok().map(|metadata| metadata.len())
    }

    pub(super) fn scope_upload_tool(&self, toolbox: &mut ToolBox) {
        if let Some(tool) = toolbox.remove("upload_file") {
            toolbox.insert(
                "upload_file".into(),
                Box::new(ScopedTool {
                    tool,
                    path_key: "local_path",
                    workspace: self.clone(),
                }),
            );
        }
    }

    pub fn new(root: &Path, protected: &[PathBuf]) -> anyhow::Result<Self> {
        let root = root.canonicalize().context("无法打开所选目录")?;
        ensure!(root.is_dir(), "请选择文件夹");
        let protected: Vec<_> = protected
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        ensure!(
            !protected.iter().any(|path| root.starts_with(path)),
            "请选择应用配置目录以外的工作区"
        );
        Ok(Self {
            root,
            protected,
            undo_db: None,
        })
    }

    fn check(&self, path: &Path) -> anyhow::Result<()> {
        ensure!(path.starts_with(&self.root), "路径超出所选工作区");
        ensure!(
            !self
                .protected
                .iter()
                .any(|protected| path.starts_with(protected))
                && !path.components().any(is_private_config),
            "此路径包含受保护的应用配置"
        );
        Ok(())
    }

    fn candidate(&self, value: &str) -> anyhow::Result<PathBuf> {
        ensure!(!value.is_empty(), "文件路径不能为空");
        let path = Path::new(value);
        for component in path.components() {
            if let Component::Normal(name) = component {
                ensure!(
                    !name.to_string_lossy().contains(':'),
                    "路径包含不受支持的名称"
                );
                ensure!(!is_private_config(component), "此路径包含受保护的应用配置");
            }
        }
        if !path.is_absolute() {
            ensure!(
                !matches!(
                    path.components().next(),
                    Some(Component::Prefix(_) | Component::RootDir)
                ),
                "请使用工作区相对路径或完整路径"
            );
        }
        Ok(self.root.join(path))
    }

    // 用规范化路径验证实际的落点。删除路径还需关注链接或重解析点指向何处。
    fn resolve(&self, value: &str, for_delete: bool) -> anyhow::Result<PathBuf> {
        let supplied = self.candidate(value)?;
        let resolved = supplied.canonicalize().context("无法打开指定路径")?;
        self.check(&resolved)?;
        if for_delete {
            let metadata = fs::symlink_metadata(&supplied)?;
            ensure!(
                metadata.is_file() && !is_reparse_point(&metadata),
                "仅允许删除工作区内的普通文件"
            );
        }
        Ok(resolved)
    }

    fn new_directory(&self, location: &Path) -> anyhow::Result<PathBuf> {
        ensure!(
            matches!(
                location.components().next_back(),
                Some(Component::Normal(_))
            ),
            "请指定新的解压目录"
        );
        let parent = location.parent().context("解压目录缺少父目录")?;
        let parent = parent.canonicalize().context("解压目录的父目录必须存在")?;
        let destination = parent.join(location.file_name().context("解压目录缺少名称")?);
        self.check(&destination)?;
        Ok(destination)
    }

    pub(super) fn scope_file_tools(&self, toolbox: &mut ToolBox) {
        let mut unscoped = std::mem::take(toolbox);
        for (name, path_key) in [
            ("list_files", "path"),
            ("read_file", "file_path"),
            ("delete_files", "file_path"),
            ("unzip_file", "zip_path"),
            ("read_media", "file_path"),
            ("read_audio", "file_path"),
        ] {
            if let Some(tool) = unscoped.remove(name) {
                toolbox.insert(
                    name.into(),
                    Box::new(ScopedTool {
                        tool,
                        path_key,
                        workspace: self.clone(),
                    }),
                );
            }
        }
    }
}

fn is_private_config(component: Component<'_>) -> bool {
    let Component::Normal(name) = component else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();
    let name = name.trim_end_matches(['.', ' ']);
    name == ".env" || name.starts_with(".env.") || name.starts_with("agent-memory")
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

struct ScopedTool {
    tool: Box<dyn Tool>,
    path_key: &'static str,
    workspace: Workspace,
}

#[async_trait::async_trait]
impl Tool for ScopedTool {
    fn name(&self) -> &str {
        self.tool.name()
    }

    fn description(&self) -> &str {
        if self.name() == "delete_files" && self.workspace.undo_db.is_some() {
            return "Deletes a workspace file after approval and retains its contents for undo.";
        }
        self.tool.description()
    }

    fn parameters(&self) -> Value {
        self.tool.parameters()
    }

    fn requires_confirmation(&self) -> bool {
        self.tool.requires_confirmation() || matches!(self.name(), "unzip_file" | "read_audio")
    }

    fn get_confirmation_message(&self, args: &Value) -> String {
        self.tool.get_confirmation_message(args)
    }

    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        let mut args: Value = serde_json::from_str(args_json)?;
        let value = args[self.path_key]
            .as_str()
            .context("工具参数缺少文件路径")?;
        let resolved = self
            .workspace
            .resolve(value, self.name() == "delete_files")?;
        if self.name() == "delete_files" && self.workspace.undo_db.is_some() {
            let workspace = self.workspace.clone();
            return tokio::task::spawn_blocking(move || undo::delete(&workspace, &resolved))
                .await?;
        }
        if self.name() == "unzip_file" {
            let destination = match args["extract_to"].as_str() {
                Some(value) => self.workspace.candidate(value)?,
                None => resolved.with_extension(""),
            };
            let destination = self.workspace.new_directory(&destination)?;
            return tokio::task::spawn_blocking(move || {
                unzip_into_new_directory(&resolved, &destination)
            })
            .await?;
        }
        args[self.path_key] = Value::String(
            resolved
                .to_str()
                .context("文件路径无法表示为 UTF-8")?
                .into(),
        );
        self.tool.execute(&args.to_string(), context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_external_documents_without_overwriting_or_copying_private_files() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let protected = tempfile::tempdir().unwrap();
        let file = source.path().join("input.csv");
        let private = protected.path().join("secret.csv");
        fs::write(&file, "count\n3").unwrap();
        fs::write(&private, "private").unwrap();
        let workspace = Workspace::new(root.path(), &[protected.path().to_owned()]).unwrap();
        assert!(
            workspace
                .import_attachments(&[file.clone(), private])
                .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        let imported = workspace.import_attachments(&[file]).unwrap();
        assert_eq!(imported[0].0, "input.csv");
        assert!(workspace.has_attachment(&imported[0].1));
        assert_eq!(
            fs::read_to_string(root.path().join(&imported[0].1)).unwrap(),
            "count\n3"
        );
    }

    struct UploadProbe;

    #[async_trait::async_trait]
    impl Tool for UploadProbe {
        fn name(&self) -> &str {
            "upload_file"
        }
        fn description(&self) -> &str {
            "Test upload boundary"
        }
        fn parameters(&self) -> Value {
            serde_json::json!({})
        }
        fn requires_confirmation(&self) -> bool {
            true
        }
        async fn execute(&self, args: &str, _: &ExecutionContext) -> anyhow::Result<String> {
            Ok(args.to_owned())
        }
    }

    #[tokio::test]
    async fn desktop_upload_resolves_workspace_paths_and_blocks_private_files() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(root.path().join("input.csv"), "value\n3").unwrap();
        fs::write(root.path().join(".env"), "private").unwrap();
        fs::write(outside.path().join("outside.csv"), "private").unwrap();
        let private = root.path().join("settings");
        fs::create_dir(&private).unwrap();
        fs::write(private.join("secrets.txt"), "private").unwrap();
        let workspace = Workspace::new(root.path(), &[private]).unwrap();
        let mut tools = ToolBox::new();
        tools.insert("upload_file".into(), Box::new(UploadProbe));
        workspace.scope_upload_tool(&mut tools);
        let tool = &tools["upload_file"];
        assert!(tool.requires_confirmation());
        let context =
            ExecutionContext::new(crate::session::model::Session::new("upload".into(), None));
        let output = tool
            .execute(
                r#"{"local_path":"input.csv","sandbox_path":"input.csv"}"#,
                &context,
            )
            .await
            .unwrap();
        let parsed: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            Path::new(parsed["local_path"].as_str().unwrap()),
            root.path().join("input.csv").canonicalize().unwrap()
        );
        for path in [
            ".env".to_owned(),
            "settings/secrets.txt".to_owned(),
            outside.path().join("outside.csv").display().to_string(),
        ] {
            assert!(
                tool.execute(
                    &serde_json::json!({"local_path":path}).to_string(),
                    &context
                )
                .await
                .is_err()
            );
        }
    }

    #[test]
    fn workspace_rejects_outside_paths_and_protected_config() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(root.path().join("document.txt"), "ok").unwrap();
        fs::write(root.path().join(".env"), "private").unwrap();
        let private = root.path().join("settings");
        fs::create_dir(&private).unwrap();
        let workspace = Workspace::new(root.path(), &[private]).unwrap();
        assert!(workspace.resolve("document.txt", false).is_ok());
        assert!(
            workspace
                .resolve(outside.path().to_str().unwrap(), false)
                .is_err()
        );
        assert!(workspace.resolve(".env", false).is_err());
        assert!(workspace.resolve("settings", false).is_err());
        assert!(workspace.resolve("document.txt:stream", false).is_err());
        assert!(
            workspace
                .new_directory(&outside.path().join("extract"))
                .is_err()
        );
    }

    #[tokio::test]
    async fn desktop_delete_tool_stays_scoped_after_approval() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let external_file = outside.path().join("keep.txt");
        fs::write(&external_file, "keep this file")?;
        let workspace = Workspace::new(root.path(), &[])?;
        let mut tools = crate::tool::build_file_explorer_toolbox("unused");
        workspace.scope_file_tools(&mut tools);
        let delete = &tools["delete_files"];
        assert!(delete.requires_confirmation());
        let context =
            ExecutionContext::new(crate::session::model::Session::new("test".into(), None));
        let args = serde_json::json!({ "file_path": external_file });
        assert!(delete.execute(&args.to_string(), &context).await.is_err());
        assert!(external_file.is_file());
        Ok(())
    }
}
