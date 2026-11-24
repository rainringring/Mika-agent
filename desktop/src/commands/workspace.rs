//! 处理桌面文件交互，包括选择附件、打开已核验产物的目录和撤回文件操作。

use super::{Attachment, Desktop, Snapshot};
use mika::application::PermissionMode;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

#[tauri::command]
pub async fn open_artifact_directory(
    desktop: State<'_, Desktop>,
    session_id: String,
    tool_call_id: String,
) -> Result<(), String> {
    let directory = {
        let state = desktop.lock()?;
        let active = state.active.as_ref().ok_or("请先打开会话。")?;
        let session = &active.conversation.session;
        if session.session_id != session_id {
            return Err("当前会话已切换。".into());
        }
        let path = crate::verification::successful_writes(
            session.events.iter().flat_map(|event| &event.content),
        )
        .find_map(|(id, path)| (id == tool_call_id).then_some(path))
        .ok_or("找不到已写入的成品。")?;
        desktop
            .scope(&active.workspace)
            .and_then(|scope| scope.output_directory(path))
            .map_err(|error| error.to_string())?
    };
    tokio::task::spawn_blocking(move || {
        crate::browser::shell_open(dunce::simplified(&directory).as_os_str())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn undo_file_operation(
    desktop: State<'_, Desktop>,
    operation_id: String,
    workspace: Option<String>,
) -> Result<Snapshot, String> {
    let state = loop {
        if let Some(workspace) = workspace.as_deref() {
            let mut running = desktop
                .running_turn
                .lock()
                .map_err(|_| "无法停止当前任务。")?;
            if running
                .as_ref()
                .is_some_and(|turn| turn.workspace == Path::new(workspace))
                && let Some(turn) = running.take()
            {
                let _ = turn.stop.send(());
            }
        }
        tokio::select! {
            state = desktop.state.lock() => break state,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    };
    let active = state.active.as_ref().ok_or("请先选择工作区。")?;
    if workspace
        .as_deref()
        .is_some_and(|path| active.workspace != Path::new(path))
    {
        return Err("工作区已切换，请重新核对要撤回的文件。".into());
    }
    let scope = active.file_scope.clone().ok_or("工作区不可用。")?;
    tokio::task::spawn_blocking(move || scope.undo_file_operation(&operation_id))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    desktop.view(&state)
}

pub(super) async fn pick_folder(
    window: &WebviewWindow,
    title: &str,
) -> Result<Option<PathBuf>, String> {
    let (sender, receiver) = oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .pick_folder(move |selected| {
            let _ = sender.send(selected);
        });
    receiver
        .await
        .map_err(|_| "无法打开系统文件夹选择器。")?
        .map(|selected| {
            selected
                .into_path()
                .map_err(|_| "请选择 Windows 文件夹。".into())
        })
        .transpose()
}

#[tauri::command]
pub async fn choose_attachments(
    desktop: State<'_, Desktop>,
    window: WebviewWindow,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let active = state
        .active
        .as_mut()
        .filter(|active| active.team.is_some())
        .ok_or("请先选择可用的工作区。")?;
    if active.preferences.permission == PermissionMode::ReadOnly {
        return Err("导入附件需要在工作区创建副本，请切换权限模式。".into());
    }
    if !active.conversation.pending.is_empty() {
        return Err("请先处理工具审批。".into());
    }
    let (sender, receiver) = oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_directory(&active.workspace)
        .set_title("选择会话附件")
        .add_filter(
            "文档与数据",
            &[
                "txt", "md", "csv", "tsv", "json", "xml", "html", "pdf", "docx", "xlsx", "xls",
                "xlsb", "ods", "zip",
            ],
        )
        .pick_files(move |selected| {
            let _ = sender.send(selected);
        });
    if let Some(selected) = receiver.await.map_err(|_| "无法打开附件选择器。")? {
        if active.attachments.len() + selected.len() > 8 {
            return Err("每条消息最多添加 8 个附件。".into());
        }
        let sources = selected
            .into_iter()
            .map(|file| file.into_path())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "请选择本机文件。")?;
        let workspace = desktop
            .scope(&active.workspace)
            .map_err(|error| error.to_string())?;
        let used_bytes: u64 = active
            .attachments
            .iter()
            .filter_map(|attachment| workspace.attachment_bytes(&attachment.path))
            .sum();
        let selected_bytes = sources.iter().try_fold(0u64, |total, path| {
            let metadata = std::fs::symlink_metadata(path).map_err(|_| "无法读取附件信息。")?;
            total
                .checked_add(metadata.len())
                .ok_or("附件合计最大 96 MiB。")
        })?;
        if used_bytes.saturating_add(selected_bytes) > mika::application::MAX_ATTACHMENTS_BYTES {
            return Err("每条消息的附件合计最大 96 MiB。".into());
        }
        let imported = tokio::task::spawn_blocking(move || workspace.import_attachments(&sources))
            .await
            .map_err(|_| "附件导入被中断。")?
            .map_err(|error| format!("无法导入附件：{error}"))?;
        active.attachments.extend(
            imported
                .into_iter()
                .map(|(name, path)| Attachment { name, path }),
        );
    }
    desktop.view(&state)
}

#[tauri::command]
pub async fn remove_attachment(
    desktop: State<'_, Desktop>,
    path: String,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    active
        .attachments
        .retain(|attachment| attachment.path != path);
    desktop.view(&state)
}
