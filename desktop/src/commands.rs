use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use ai_agent::{
    agent::{
        confirmation::{PendingToolCall, ToolConfirmation},
        context::TurnObserver,
        event::{ContentItem, Event},
        runtime::AgentStatus,
    },
    application::{DesktopFeatures, DesktopProfile, Team, Workspace},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{State, UserAttentionType, WebviewWindow, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Mutex, MutexGuard, oneshot};

use crate::storage::{Conversation, SessionSummary, Settings, Store};

const TURN_TIMEOUT: Duration = Duration::from_secs(180);

pub struct Desktop {
    config_dir: PathBuf,
    config_error: bool,
    store: Store,
    state: Mutex<AppState>,
}

#[derive(Default)]
struct AppState {
    settings: Settings,
    active: Option<Active>,
    initialized: bool,
}

struct Active {
    workspace: PathBuf,
    team: Option<Team>,
    conversation: Conversation,
}

impl Desktop {
    pub fn new(config_dir: PathBuf, config_error: bool, store: Store) -> anyhow::Result<Self> {
        let settings = store.settings()?;
        Ok(Self {
            config_dir,
            config_error,
            store,
            state: Mutex::new(AppState {
                settings,
                ..AppState::default()
            }),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, AppState>, String> {
        self.state
            .try_lock()
            .map_err(|_| "当前操作正在执行，请稍候。".into())
    }

    fn skills_directory(&self, settings: &Settings) -> PathBuf {
        settings
            .skills_directory
            .clone()
            .or_else(|| std::env::var_os("SKILLS_DIR").map(PathBuf::from))
            .unwrap_or_else(|| self.store.directory.join("skills"))
    }

    fn scope(&self, path: &Path) -> anyhow::Result<Workspace> {
        Workspace::new(
            path,
            &[self.config_dir.clone(), self.store.directory.clone()],
        )
    }

    async fn open(
        &self,
        settings: &Settings,
        workspace: PathBuf,
        mut conversation: Conversation,
    ) -> Result<Active, String> {
        uuid::Uuid::parse_str(&conversation.session.session_id).map_err(|_| "会话 ID 无效。")?;
        conversation.refresh_approval();
        let team = if let Ok(scope) = self.scope(&workspace) {
            let private_directory = self
                .store
                .workspace_directory(&workspace)
                .map_err(storage_error)?;
            let mut skills_directory = self.skills_directory(settings);
            if !self.allowed_skills_directory(&skills_directory) {
                // A skills directory must not grant the sandbox access to application secrets.
                skills_directory = self.store.directory.join("skills");
            }
            let team = Team::for_desktop(
                scope,
                DesktopProfile {
                    private_directory: &private_directory,
                    session_id: &conversation.session.session_id,
                    skills_directory: &skills_directory,
                    features: settings.features,
                },
            )
            .await
            .map_err(|error| {
                eprintln!("Unable to initialize Agent team: {error:#}");
                "无法初始化 Agent 团队。".to_string()
            })?;
            team.runner
                .restore(conversation.session.clone())
                .await
                .map_err(storage_error)?;
            Some(team)
        } else {
            None
        };
        Ok(Active {
            workspace,
            team,
            conversation,
        })
    }

    fn allowed_skills_directory(&self, path: &Path) -> bool {
        let Ok(path) = path.canonicalize() else {
            return true;
        };
        let exposes_app = [&self.config_dir, &self.store.directory]
            .into_iter()
            .filter_map(|directory| directory.canonicalize().ok())
            .any(|private| private.starts_with(&path));
        let exposes_workspaces = self
            .store
            .directory
            .join("workspaces")
            .canonicalize()
            .is_ok_and(|private| private.starts_with(&path) || path.starts_with(&private));
        !exposes_app && !exposes_workspaces
    }

    fn view(&self, state: &AppState) -> Result<Snapshot, String> {
        Ok(Snapshot {
            config_dir: self.config_dir.display().to_string(),
            config_error: self.config_error,
            credentials_ready: !self.config_error && has_env("OPENAI_API_KEY"),
            audio_configured: has_env("AUDIO_MODEL"),
            features: state.settings.features,
            skills_directory: self.skills_directory(&state.settings).display().to_string(),
            sessions: self.store.list().map_err(storage_error)?,
            active: state.active.as_ref().map(|active| {
                let team = active.team.as_ref();
                let conversation = &active.conversation;
                ActiveView {
                    id: conversation.session.session_id.clone(),
                    workspace: active.workspace.display().to_string(),
                    model: team.map(|team| team.model.clone()),
                    can_run: team.is_some(),
                    mcp: team.map(|team| team.mcp.clone()).unwrap_or_default(),
                    unavailable: team
                        .map(|team| team.unavailable.clone())
                        .unwrap_or_default(),
                    code: team.is_some_and(|team| team.code),
                    skills: team.map_or(0, |team| team.skills),
                    memory: team.is_some_and(|team| team.memory.is_some()),
                    tools: team
                        .map(|team| {
                            let mut tools: Vec<_> = team
                                .members
                                .iter()
                                .flat_map(|member| member.tools.clone())
                                .collect();
                            tools.sort();
                            tools.dedup();
                            tools
                        })
                        .unwrap_or_default(),
                    events: conversation.session.events.clone(),
                    output: conversation.output.clone(),
                    pending: if team.is_some() {
                        conversation.pending.clone()
                    } else {
                        Vec::new()
                    },
                    approval_id: conversation.approval_id.clone(),
                    error: conversation.error.clone(),
                }
            }),
        })
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    config_dir: String,
    config_error: bool,
    credentials_ready: bool,
    audio_configured: bool,
    features: DesktopFeatures,
    skills_directory: String,
    sessions: Vec<SessionSummary>,
    active: Option<ActiveView>,
}

#[derive(Serialize)]
struct ActiveView {
    id: String,
    workspace: String,
    model: Option<String>,
    can_run: bool,
    mcp: Vec<&'static str>,
    unavailable: Vec<String>,
    code: bool,
    skills: usize,
    memory: bool,
    tools: Vec<String>,
    events: Vec<Event>,
    output: Option<String>,
    pending: Vec<PendingToolCall>,
    approval_id: Option<String>,
    error: Option<String>,
}

#[tauri::command]
pub async fn snapshot(desktop: State<'_, Desktop>) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    if !state.initialized {
        if let Some(path) = state.settings.last_workspace.clone() {
            let conversation = desktop
                .store
                .latest(&path)
                .map_err(storage_error)?
                .unwrap_or_default();
            state.active = Some(desktop.open(&state.settings, path, conversation).await?);
        }
        state.initialized = true;
    }
    desktop.view(&state)
}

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

#[tauri::command]
pub async fn save_features(
    desktop: State<'_, Desktop>,
    features: DesktopFeatures,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let mut settings = state.settings.clone();
    settings.features = features;
    apply_settings(&desktop, &mut state, settings).await?;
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
        Some(active) => Some(
            desktop
                .open(
                    &settings,
                    active.workspace.clone(),
                    active.conversation.clone(),
                )
                .await?,
        ),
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

async fn pick_folder(window: &WebviewWindow, title: &str) -> Result<Option<PathBuf>, String> {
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
pub async fn send_turn(
    desktop: State<'_, Desktop>,
    window: WebviewWindow,
    input: String,
    on_update: Channel<Value>,
) -> Result<Snapshot, String> {
    let input = input.trim();
    if input.is_empty() || input.chars().count() > 24_000 {
        return Err("请输入 1 至 24,000 个字符。".into());
    }
    if desktop.config_error || !has_env("OPENAI_API_KEY") {
        return Err("请先配置模型 API 密钥。".into());
    }
    let mut state = desktop.lock()?;
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    if active.conversation.approval_id.is_some() || active.conversation.error.is_some() {
        return Err("请先处理审批或新建会话。".into());
    }
    run(&desktop.store, active, Some(input), None, on_update).await?;
    notify_turn_end(&window, &active.conversation);
    desktop.view(&state)
}

#[derive(Deserialize)]
pub struct Decision {
    tool_call_id: String,
    approved: bool,
}

#[tauri::command]
pub async fn confirm_turn(
    desktop: State<'_, Desktop>,
    window: WebviewWindow,
    approval_id: String,
    decisions: Vec<Decision>,
    on_update: Channel<Value>,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    if active.conversation.approval_id.as_deref() != Some(&approval_id) {
        return Err("这批审批已失效。".into());
    }
    let confirmations = validate_decisions(&active.conversation.pending, decisions)?;
    run(&desktop.store, active, None, Some(confirmations), on_update).await?;
    notify_turn_end(&window, &active.conversation);
    desktop.view(&state)
}

fn validate_decisions(
    pending: &[PendingToolCall],
    decisions: Vec<Decision>,
) -> Result<Vec<ToolConfirmation>, String> {
    let invalid = "审批条目与本轮请求不匹配。";
    if pending.is_empty() || decisions.len() != pending.len() {
        return Err("请为本轮每个待确认工具选择允许或拒绝。".into());
    }
    let mut choices: HashMap<_, _> = decisions
        .into_iter()
        .map(|decision| (decision.tool_call_id, decision.approved))
        .collect();
    pending
        .iter()
        .map(|call| {
            let tool_call_id = call.tool_call.tool_call_id.clone();
            let approved = choices.remove(&tool_call_id).ok_or(invalid)?;
            Ok(ToolConfirmation {
                tool_call_id,
                approved,
                reason: (!approved).then(|| "用户在桌面端拒绝了此工具。".into()),
                modified_arguments: None,
            })
        })
        .collect()
}

async fn run(
    store: &Store,
    active: &mut Active,
    input: Option<&str>,
    confirmations: Option<Vec<ToolConfirmation>>,
    on_update: Channel<Value>,
) -> Result<(), String> {
    let team = active.team.as_ref().ok_or("此会话的工作区不可用。")?;
    let mut interrupted = active.conversation.clone();
    if let Some(input) = input {
        interrupted.session.events.push(Event::new(
            "interrupted",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: input.into(),
            }],
        ));
    }
    let resuming = confirmations.is_some();
    let next = if resuming {
        "已提交的审批无法重试。请核对操作结果后新建会话。"
    } else {
        "请新建会话后重试。"
    };
    interrupted.fail(format!("上次任务未正常结束。{next}"));
    store
        .begin(&active.workspace, &active.conversation, &interrupted)
        .map_err(storage_error)?;

    let observer = TurnObserver::new(move |update| {
        if let Ok(data) = serde_json::to_value(update) {
            let _ = on_update.send(data);
        }
    });
    let operation = team.runner.run_observed(
        &active.conversation.session.session_id,
        input,
        confirmations,
        Some(observer),
    );
    let mut conversation = match tokio::time::timeout(TURN_TIMEOUT, operation).await {
        Ok(Ok(result)) => Conversation {
            session: result.context.session,
            output: result.output,
            pending: if result.status == AgentStatus::PendingConfirmation {
                result.pending_tool_calls
            } else {
                Vec::new()
            },
            error: None,
            approval_id: None,
        },
        outcome => {
            let error = if let Ok(Err(error)) = outcome {
                eprintln!("Agent workflow failed: {error:#}");
                "任务执行失败，请检查模型和工具服务配置。"
            } else {
                "任务超过等待时间。"
            };
            interrupted.fail(format!("{error}{next}"));
            interrupted.clone()
        }
    };
    if let Err(error) = store.finish(&conversation) {
        eprintln!("Failed to save turn: {error:#}");
        conversation.fail(format!("任务历史保存失败。{next}"));
    }
    conversation.refresh_approval();
    active.conversation = conversation;
    Ok(())
}

fn notify_turn_end(window: &WebviewWindow, conversation: &Conversation) {
    if conversation.pending.is_empty() && matches!(window.is_focused(), Ok(false)) {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

fn storage_error(error: anyhow::Error) -> String {
    eprintln!("Desktop storage error: {error:#}");
    "无法读写本地会话或设置，或者此会话已在另一个窗口中更新。".into()
}

fn has_env(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_agent::agent::event::ToolCall;

    #[test]
    fn approval_requires_one_decision_for_each_current_call() {
        let pending = ["first", "second"].map(|id| PendingToolCall {
            confirmation_message: "approve?".into(),
            tool_call: ToolCall {
                tool_call_id: id.into(),
                name: "delete_files".into(),
                arguments: Value::Null,
            },
        });
        let decision = |id: &str, approved| Decision {
            tool_call_id: id.into(),
            approved,
        };
        assert!(validate_decisions(&pending, vec![decision("first", true)]).is_err());
        assert!(
            validate_decisions(
                &pending,
                vec![decision("first", true), decision("first", true)]
            )
            .is_err()
        );
        let accepted = validate_decisions(
            &pending,
            vec![decision("second", false), decision("first", true)],
        )
        .unwrap();
        assert!(accepted[0].approved);
        assert!(!accepted[1].approved);
    }
}
