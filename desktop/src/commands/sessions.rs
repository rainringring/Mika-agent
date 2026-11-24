//! 处理工作区选择与会话的新建、切换和删除，并载入当前会话的运行状态。

use super::{AppState, Desktop, Snapshot, storage_error, workspace::pick_folder};
use crate::storage::Conversation;
use std::path::PathBuf;
use tauri::{State, WebviewWindow};

#[tauri::command]
pub async fn choose_workspace(
    window: WebviewWindow,
    desktop: State<'_, Desktop>,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    if let Some(path) = pick_folder(&window, "选择工作区文件夹").await? {
        desktop.scope(&path).map_err(|error| error.to_string())?;
        if !state
            .active
            .as_ref()
            .is_some_and(|active| active.workspace == path && active.team.is_some())
        {
            let conversation = desktop
                .store
                .latest(&path)
                .map_err(storage_error)?
                .unwrap_or_default();
            activate(&desktop, &mut state, path, conversation).await?;
        }
    }
    desktop.view(&state)
}

#[tauri::command]
pub async fn open_session(desktop: State<'_, Desktop>, id: String) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    if !state
        .active
        .as_ref()
        .is_some_and(|active| active.conversation.session.session_id == id)
    {
        let (path, conversation) = desktop
            .store
            .get(&id)
            .map_err(storage_error)?
            .ok_or("找不到这个会话。")?;
        activate(&desktop, &mut state, path, conversation).await?;
    }
    desktop.view(&state)
}

#[tauri::command]
pub async fn new_session(desktop: State<'_, Desktop>) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let path = state
        .active
        .as_ref()
        .filter(|active| active.team.is_some())
        .ok_or("请先选择可用的工作区。")?
        .workspace
        .clone();
    activate(&desktop, &mut state, path, Conversation::default()).await?;
    desktop.view(&state)
}

#[tauri::command]
pub async fn delete_session(desktop: State<'_, Desktop>, id: String) -> Result<Snapshot, String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "会话 ID 无效。")?;
    let mut state = desktop.lock()?;
    let replacement = if let Some(active) = state.active.as_ref()
        && active.conversation.session.session_id == id
    {
        Some(
            desktop
                .open(
                    &state.settings,
                    active.workspace.clone(),
                    Conversation::default(),
                )
                .await?,
        )
    } else {
        None
    };
    desktop.store.delete(&id).map_err(storage_error)?;
    if let Some(active) = replacement {
        state.active = Some(active);
    }
    desktop.view(&state)
}

async fn activate(
    desktop: &Desktop,
    state: &mut AppState,
    path: PathBuf,
    conversation: Conversation,
) -> Result<(), String> {
    let active = desktop
        .open(&state.settings, path.clone(), conversation)
        .await?;
    let mut settings = state.settings.clone();
    settings.last_workspace = Some(path);
    desktop
        .store
        .save_settings(&settings)
        .map_err(storage_error)?;
    state.settings = settings;
    state.active = Some(active);
    Ok(())
}
