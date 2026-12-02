//! 管理全局功能开关、技能目录和会话偏好，应用设置后返回最新桌面快照。

use super::{AppState, Desktop, Snapshot, storage_error, workspace::pick_folder};
use crate::model_connection::ModelConnectionChange;
use crate::storage::{SessionPreferences, Settings};
use mika::application::{DesktopFeatures, PermissionMode};
use tauri::{State, WebviewWindow};

#[tauri::command]
pub async fn save_features(
    desktop: State<'_, Desktop>,
    features: DesktopFeatures,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let mut settings = editable_settings(&state)?;
    settings.features = DesktopFeatures {
        permission: settings.features.permission,
        reasoning: settings.features.reasoning,
        ..features
    };
    apply_settings(&desktop, &mut state, settings).await?;
    desktop.view(&state)
}

#[tauri::command]
pub async fn save_model_connection(
    desktop: State<'_, Desktop>,
    connection: ModelConnectionChange,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let mut settings = editable_settings(&state)?;
    settings.model_connection = connection.apply(settings.model_connection.as_ref())?;
    if let Some(candidate) = &settings.model_connection {
        candidate.verify().await?;
    }
    apply_settings(&desktop, &mut state, settings).await?;
    desktop.view(&state)
}

fn editable_settings(state: &AppState) -> Result<Settings, String> {
    if state
        .active
        .as_ref()
        .is_some_and(|active| !active.conversation.pending.is_empty())
    {
        return Err("请先处理当前会话的工具审批，再更改设置。".into());
    }
    Ok(state.settings.clone())
}

#[tauri::command]
pub async fn save_session_preferences(
    desktop: State<'_, Desktop>,
    session_id: String,
    preferences: SessionPreferences,
    confirm_full_access: Option<bool>,
    confirm_irreversible: Option<bool>,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let active = state.active.as_ref().ok_or("请先选择工作区。")?;
    if active.team.is_none() || active.conversation.session.session_id != session_id {
        return Err("当前会话已更换或不可用。".into());
    }
    if !active.conversation.pending.is_empty() {
        return Err("请先处理当前会话的工具审批。".into());
    }
    if active.preferences == preferences {
        return desktop.view(&state);
    }
    if preferences.permission == PermissionMode::FullAccess
        && active.preferences.permission != PermissionMode::FullAccess
        && confirm_full_access != Some(true)
    {
        return Err("请确认在当前会话启用完全访问。".into());
    }
    if preferences.allow_irreversible
        && !active.preferences.allow_irreversible
        && confirm_irreversible != Some(true)
    {
        return Err("请确认在当前会话允许不可撤回操作。".into());
    }
    let mut updated = active.conversation.clone();
    updated.preferences = Some(preferences);
    let mut reopened = desktop
        .open(&state.settings, active.workspace.clone(), updated)
        .await?;
    reopened.attachments.clone_from(&active.attachments);
    desktop
        .store
        .begin(
            &active.workspace,
            &active.conversation,
            &reopened.conversation,
        )
        .map_err(storage_error)?;
    state.active = Some(reopened);
    desktop.view(&state)
}

#[tauri::command]
pub async fn choose_skills_directory(
    window: WebviewWindow,
    desktop: State<'_, Desktop>,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    if let Some(path) = pick_folder(&window, "选择技能文件夹").await? {
        let resolved = path.canonicalize().map_err(|_| "无法打开所选技能目录。")?;
        if !resolved.is_dir() || !desktop.allowed_skills_directory(&resolved) {
            return Err("请选择专门存放技能的文件夹。".into());
        }
        let mut settings = state.settings.clone();
        settings.skills_directory = Some(path);
        apply_settings(&desktop, &mut state, settings).await?;
    }
    desktop.view(&state)
}

async fn apply_settings(
    desktop: &Desktop,
    state: &mut AppState,
    settings: Settings,
) -> Result<(), String> {
    let active = match &state.active {
        Some(active) => {
            let mut reopened = desktop
                .open(
                    &settings,
                    active.workspace.clone(),
                    active.conversation.clone(),
                )
                .await?;
            reopened.attachments.clone_from(&active.attachments);
            Some(reopened)
        }
        None => None,
    };
    desktop
        .store
        .save_settings(&settings)
        .map_err(storage_error)?;
    state.settings = settings;
    state.active = active;
    Ok(())
}
