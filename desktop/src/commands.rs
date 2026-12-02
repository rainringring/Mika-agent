//! 持有桌面会话和当前执行的共享状态，并把内部数据映射成 WebView 使用的快照。

pub(crate) mod chat;
pub(crate) mod preferences;
pub(crate) mod sessions;
pub(crate) mod workspace;

use crate::{
    host_shell::{HostPowerShell, OpenDesktopApp, OpenWeChat},
    storage::{Conversation, SessionPreferences, SessionSummary, Settings, Store, show_user_text},
};
use mika::{
    agent::{confirmation::PendingToolCall, event::Event},
    application::{
        DesktopFeatures, DesktopProfile, Team, UndoAction, Workspace, supports_reasoning_levels,
    },
    tool::Tool,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex as SyncMutex,
};
use tauri::State;
use tokio::sync::{Mutex, MutexGuard, mpsc, oneshot};

pub struct Desktop {
    config_dir: PathBuf,
    config_error: bool,
    store: Store,
    state: Mutex<AppState>,
    running_turn: SyncMutex<Option<RunningTurn>>,
}

struct RunningTurn {
    id: String,
    workspace: PathBuf,
    stop: oneshot::Sender<()>,
    supplements: mpsc::Sender<Event>,
}

#[derive(Default)]
struct AppState {
    settings: Settings,
    active: Option<Active>,
    initialized: bool,
}

struct Active {
    workspace: PathBuf,
    preferences: SessionPreferences,
    file_scope: Option<Workspace>,
    team: Option<Team>,
    conversation: Conversation,
    attachments: Vec<Attachment>,
}

#[derive(Clone, Serialize)]
pub struct Attachment {
    name: String,
    path: String,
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
            running_turn: SyncMutex::new(None),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, AppState>, String> {
        self.state
            .try_lock()
            .map_err(|_| "当前操作正在执行，请稍候。".into())
    }

    fn model_api(&self, settings: &Settings) -> Result<Option<mika::llm::ModelApi>, String> {
        match &settings.model_connection {
            Some(saved) => saved.client().map(Some),
            None if !self.config_error && has_env("OPENAI_API_KEY") => Ok(None),
            None => Err("请在设置中配置模型 API 密钥。".into()),
        }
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
        let preferences = conversation.effective_preferences(settings.features);
        let features = DesktopFeatures {
            permission: preferences.permission,
            reasoning: preferences.reasoning,
            ..settings.features
        };
        let mut file_scope = None;
        let model = crate::model_connection::model_name(settings.model_connection.as_ref());
        let team = if let Ok(scope) = self.scope(&workspace) {
            let private_directory = self
                .store
                .workspace_directory(&workspace)
                .map_err(storage_error)?;
            let scope = scope.with_undo(&private_directory);
            file_scope = Some(scope.clone());
            let mut skills_directory = self.skills_directory(settings);
            if !self.allowed_skills_directory(&skills_directory) {
                // A skills directory must not grant the sandbox access to application secrets.
                skills_directory = self.store.directory.join("skills");
            }
            let team = Team::for_desktop(
                scope,
                DesktopProfile {
                    model: &model,
                    private_directory: &private_directory,
                    session_id: &conversation.session.session_id,
                    skills_directory: &skills_directory,
                    features,
                    reversible_only: !preferences.allow_irreversible,
                    browser_tool: Some(Box::new(crate::browser::OpenBrowser)),
                    host_tools: [
                        Box::new(HostPowerShell(workspace.clone())) as Box<dyn Tool>,
                        Box::new(OpenWeChat(workspace.clone())),
                        Box::new(OpenDesktopApp(workspace.clone())),
                    ]
                    .into_iter()
                    .map(|tool| (tool.name().to_owned(), tool))
                    .collect(),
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
            preferences,
            file_scope,
            team,
            conversation,
            attachments: Vec::new(),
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
        let saved = state.settings.model_connection.as_ref();
        let model_connection = crate::model_connection::ModelConnectionView::from_saved(saved);
        Ok(Snapshot {
            app_version: env!("CARGO_PKG_VERSION"),
            config_error: self.config_error,
            credentials_ready: saved.map_or_else(
                || !self.config_error && has_env("OPENAI_API_KEY"),
                |saved| saved.credentials_ready(),
            ),
            audio_configured: has_env("AUDIO_MODEL"),
            reasoning_supported: supports_reasoning_levels(&model_connection.model),
            model_connection,
            features: state.settings.features,
            skills_directory: self.skills_directory(&state.settings).display().to_string(),
            sessions: self.store.list().map_err(storage_error)?,
            active: state.active.as_ref().map(|active| {
                let team = active.team.as_ref();
                let conversation = &active.conversation;
                ActiveView {
                    id: conversation.session.session_id.clone(),
                    preferences: active.preferences,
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
                    events: conversation
                        .session
                        .events
                        .iter()
                        .cloned()
                        .map(|mut event| {
                            let original =
                                conversation.user_text.get(&event.id).map(String::as_str);
                            show_user_text(&mut event, original);
                            event
                        })
                        .collect(),
                    output: conversation.output.clone(),
                    stopped: conversation.stopped,
                    pending: if team.is_some() {
                        conversation.pending.clone()
                    } else {
                        Vec::new()
                    },
                    approval_id: conversation.approval_id.clone(),
                    error: conversation.error.as_ref().map(|error| {
                        error
                            .replace("请新建会话后重试。", "可以在本会话继续。")
                            .replace(
                                "请核对操作结果后新建会话。",
                                "请核对操作结果后在本会话继续。",
                            )
                    }),
                    verification_warning: conversation.verification_warning.clone(),
                    verified_files: active.file_scope.as_ref().map_or_else(Vec::new, |scope| {
                        conversation
                            .verified_files
                            .iter()
                            .filter(|path| scope.has_output_file(path))
                            .cloned()
                            .collect()
                    }),
                    artifact_directories: active.file_scope.as_ref().map_or_else(
                        HashMap::new,
                        |scope| {
                            crate::verification::successful_writes(
                                conversation
                                    .session
                                    .events
                                    .iter()
                                    .flat_map(|event| &event.content),
                            )
                            .filter_map(|(id, path)| {
                                let directory = scope.output_directory(path).ok()?;
                                Some((
                                    id.to_owned(),
                                    dunce::simplified(&directory).display().to_string(),
                                ))
                            })
                            .collect()
                        },
                    ),
                    source_warning: conversation.source_warning.clone(),
                    reasoned_turns: conversation.reasoned_turns.clone(),
                    attachments: active.attachments.clone(),
                    undo: active
                        .file_scope
                        .as_ref()
                        .and_then(|scope| match scope.latest_undo() {
                            Ok(action) => action,
                            Err(error) => {
                                eprintln!("Unable to read workspace undo record: {error:#}");
                                None
                            }
                        }),
                }
            }),
        })
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    app_version: &'static str,
    config_error: bool,
    credentials_ready: bool,
    audio_configured: bool,
    reasoning_supported: bool,
    model_connection: crate::model_connection::ModelConnectionView,
    features: DesktopFeatures,
    skills_directory: String,
    sessions: Vec<SessionSummary>,
    active: Option<ActiveView>,
}

#[derive(Serialize)]
struct ActiveView {
    id: String,
    preferences: SessionPreferences,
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
    stopped: bool,
    pending: Vec<PendingToolCall>,
    approval_id: Option<String>,
    error: Option<String>,
    verification_warning: Option<String>,
    verified_files: Vec<String>,
    artifact_directories: HashMap<String, String>,
    source_warning: Option<String>,
    reasoned_turns: Vec<String>,
    attachments: Vec<Attachment>,
    undo: Option<UndoAction>,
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

fn storage_error(error: anyhow::Error) -> String {
    eprintln!("Desktop storage error: {error:#}");
    "无法读写本地会话或设置，或者此会话已在另一个窗口中更新。".into()
}

fn has_env(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.trim().is_empty())
}
