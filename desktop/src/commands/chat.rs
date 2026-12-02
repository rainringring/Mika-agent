//! 处理发送、编辑、停止和审批续跑。运行期间把 Agent 通知转发给界面，并保存本轮结果。

use super::{Active, Desktop, RunningTurn, Snapshot, storage_error};
use crate::{
    storage::{ATTACHMENT_NOTE, Conversation, show_user_text},
    verification::{verify_deliverable, verify_sources},
};
use mika::{
    agent::{
        confirmation::{PendingToolCall, ToolConfirmation},
        context::{TurnObserver, TurnUpdate},
        event::{ContentItem, Event, ToolResultStatus},
        runtime::AgentStatus,
    },
    application::DesktopPolicy,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex as SyncMutex},
    time::Duration,
};
use tauri::{State, UserAttentionType, WebviewWindow, ipc::Channel};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};

const MAX_MESSAGE_CHARS: usize = 24_000;

#[tauri::command]
pub async fn send_turn(
    desktop: State<'_, Desktop>,
    window: WebviewWindow,
    input: String,
    edit_message_id: Option<String>,
    replace_approval_id: Option<String>,
    on_update: Channel<Value>,
) -> Result<Snapshot, String> {
    if input.trim().is_empty() || input.chars().count() > MAX_MESSAGE_CHARS {
        return Err("请输入 1 至 24,000 个字符。".into());
    }
    let mut state = desktop.lock()?;
    let model_api = desktop.model_api(&state.settings)?;
    let active = state.active.as_ref().ok_or("请先选择工作区。")?;
    if active.conversation.approval_id != replace_approval_id {
        return Err("审批状态已变化，请查看当前会话后再发送。".into());
    }
    if replace_approval_id.is_some() && edit_message_id.is_some() {
        return Err("请先处理工具审批，再编辑旧消息。".into());
    }
    let workspace = desktop
        .scope(&active.workspace)
        .map_err(|error| error.to_string())?;
    let mut attachment_bytes = 0u64;
    for attachment in &active.attachments {
        let size = workspace
            .attachment_bytes(&attachment.path)
            .ok_or("附件副本已移走，请移除该附件并重新选择。")?;
        if size > mika::application::MAX_ATTACHMENT_BYTES {
            return Err("单个附件最大 32 MiB。".into());
        }
        attachment_bytes = attachment_bytes.saturating_add(size);
    }
    if attachment_bytes > mika::application::MAX_ATTACHMENTS_BYTES {
        return Err("每条消息的附件合计最大 96 MiB。".into());
    }
    let mut prompt = input.clone();
    if !active.attachments.is_empty() {
        let paths: Vec<_> = active
            .attachments
            .iter()
            .map(|attachment| &attachment.path)
            .collect();
        prompt.push_str(ATTACHMENT_NOTE);
        prompt.push_str(&serde_json::to_string(&paths).map_err(|_| "无法列出附件。")?);
    }
    if let Some(message_id) = edit_message_id {
        let branch = active
            .conversation
            .branch_before(&message_id, active.preferences)
            .ok_or("找不到要修改的用户消息。")?;
        let mut revised = desktop
            .open(&state.settings, active.workspace.clone(), branch)
            .await?;
        revised.attachments.clone_from(&active.attachments);
        desktop
            .store
            .create_branch(&revised.workspace, &revised.conversation)
            .map_err(storage_error)?;
        state.active = Some(revised);
    }
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    if replace_approval_id.is_some() {
        discard_pending_approval(&desktop, active).await?;
    }
    let timeout = Duration::from_secs(active.preferences.reasoning.timeout_seconds());
    run(
        &desktop,
        active,
        model_api,
        Some(TurnInput {
            original: &input,
            prompt: &prompt,
            supplemental: replace_approval_id.is_some(),
        }),
        None,
        on_update,
        timeout,
    )
    .await?;
    if active.conversation.error.is_none() {
        active.attachments.clear();
    }
    notify_turn_end(&window, &active.conversation);
    desktop.view(&state)
}

#[tauri::command]
pub async fn supplement_turn(
    desktop: State<'_, Desktop>,
    turn_id: String,
    input: String,
) -> Result<String, String> {
    if input.trim().is_empty() || input.chars().count() > MAX_MESSAGE_CHARS {
        return Err("请输入 1 至 24,000 个字符。".into());
    }
    let running = desktop
        .running_turn
        .lock()
        .map_err(|_| "无法补充当前任务。")?;
    let turn = running
        .as_ref()
        .filter(|turn| turn.id == turn_id)
        .ok_or("本轮已结束，补充内容已保留在输入框。")?;
    let event = Event::supplement(input);
    let id = event.id.clone();
    turn.supplements
        .try_send(event)
        .map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => "等待处理的补充内容过多，请稍后重试。",
            mpsc::error::TrySendError::Closed(_) => "本轮已结束，补充内容已保留在输入框。",
        })?;
    Ok(id)
}

#[tauri::command]
pub async fn stop_turn(desktop: State<'_, Desktop>, turn_id: String) -> Result<(), String> {
    let mut running = desktop
        .running_turn
        .lock()
        .map_err(|_| "无法停止当前回复。")?;
    if running.as_ref().is_some_and(|turn| turn.id == turn_id)
        && let Some(turn) = running.take()
    {
        let _ = turn.stop.send(());
    }
    Ok(())
}

#[tauri::command]
pub async fn cancel_pending_turn(
    desktop: State<'_, Desktop>,
    approval_id: String,
) -> Result<Snapshot, String> {
    let mut state = desktop.lock()?;
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    if active.conversation.approval_id.as_deref() != Some(&approval_id) {
        return Err("这批审批已失效。".into());
    }
    discard_pending_approval(&desktop, active).await?;
    desktop.view(&state)
}

async fn discard_pending_approval(desktop: &Desktop, active: &mut Active) -> Result<(), String> {
    let mut stopped = active.conversation.clone();
    let canceled = stopped
        .pending
        .iter()
        .map(|pending| ContentItem::ToolResult {
            tool_call_id: pending.tool_call.tool_call_id.clone(),
            name: pending.tool_call.name.clone(),
            status: ToolResultStatus::Error,
            content: "用户取消了本次审批，此工具尚未执行。".into(),
        })
        .collect();
    stopped
        .session
        .events
        .push(Event::new("interrupted", "tool", canceled));
    stopped.clear_interrupted_calls();
    stopped.pending.clear();
    stopped.approval_id = None;
    stopped.stopped = true;
    desktop
        .store
        .begin(&active.workspace, &active.conversation, &stopped)
        .map_err(storage_error)?;
    if let Some(team) = &active.team {
        team.runner
            .restore(stopped.session.clone())
            .await
            .map_err(storage_error)?;
    }
    active.conversation = stopped;
    Ok(())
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
    let model_api = desktop.model_api(&state.settings)?;
    let active = state.active.as_mut().ok_or("请先选择工作区。")?;
    let timeout = Duration::from_secs(active.preferences.reasoning.timeout_seconds());
    if active.conversation.approval_id.as_deref() != Some(&approval_id) {
        return Err("这批审批已失效。".into());
    }
    let policy = DesktopPolicy {
        permission: active.preferences.permission,
        reversible_only: !active.preferences.allow_irreversible,
    };
    if decisions.iter().any(|decision| {
        decision.approved
            && active.conversation.pending.iter().any(|pending| {
                pending.tool_call.tool_call_id == decision.tool_call_id
                    && !policy.allows(&pending.tool_call.name)
            })
    }) {
        return Err("当前权限限制这项操作。请拒绝请求，或停止本轮后调整权限。".into());
    }
    let confirmations = validate_decisions(&active.conversation.pending, decisions)?;
    run(
        &desktop,
        active,
        model_api,
        None,
        Some(confirmations),
        on_update,
        timeout,
    )
    .await?;
    notify_turn_end(&window, &active.conversation);
    desktop.view(&state)
}

// 每个待审批调用都必须对应一条决定。以调用 ID 匹配，避免确认错条目或重复使用决定。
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

#[derive(Clone, Copy)]
struct TurnInput<'a> {
    original: &'a str,
    prompt: &'a str,
    supplemental: bool,
}

#[derive(Default)]
struct ObservedTurn {
    events: Vec<Event>,
    partial: Option<(String, String)>,
    reasoned: bool,
    last_file_payload: Option<Instant>,
}

const FILE_PAYLOAD_IDLE: Duration = Duration::from_secs(30);
const MAX_FILE_PAYLOAD_EXTENSION: Duration = Duration::from_secs(300);

struct TurnDeadlineReached;

fn active_file_deadline(
    last_payload: Option<Instant>,
    now: Instant,
    hard_deadline: Instant,
) -> Option<Instant> {
    last_payload
        .map(|last| (last + FILE_PAYLOAD_IDLE).min(hard_deadline))
        .filter(|&next| next > now)
}

async fn run_with_deadline<F: Future>(
    operation: F,
    timeout: Duration,
    observed: &SyncMutex<ObservedTurn>,
) -> Result<F::Output, TurnDeadlineReached> {
    let mut deadline = Instant::now() + timeout;
    // 后续即使持续收到参数，软截止时间也最多延长到此时刻。
    let hard_deadline = deadline + timeout.min(MAX_FILE_PAYLOAD_EXTENSION);
    let mut operation = std::pin::pin!(operation);
    loop {
        tokio::select! {
            biased;
            result = &mut operation => return Ok(result),
            _ = tokio::time::sleep_until(deadline) => {
                let last = observed.lock().ok().and_then(|state| state.last_file_payload);
                deadline = active_file_deadline(last, Instant::now(), hard_deadline)
                    .ok_or(TurnDeadlineReached)?;
            }
        }
    }
}

async fn run(
    desktop: &Desktop,
    active: &mut Active,
    model_api: Option<mika::llm::ModelApi>,
    input: Option<TurnInput<'_>>,
    confirmations: Option<Vec<ToolConfirmation>>,
    on_update: Channel<Value>,
    timeout: Duration,
) -> Result<(), String> {
    let store = &desktop.store;
    let team = active.team.as_ref().ok_or("此会话的工作区不可用。")?;
    if active.conversation.error.is_some() {
        let mut recovered = active.conversation.clone();
        recovered.clear_interrupted_calls();
        team.runner
            .restore(recovered.session)
            .await
            .map_err(storage_error)?;
    }
    let mut interrupted = active.conversation.clone();
    interrupted.preferences = Some(active.preferences);
    interrupted.verified_files.clear();
    interrupted.verification_warning = None;
    interrupted.source_warning = None;
    interrupted.output = None;
    interrupted.stopped = false;
    let submitted = input.map(|input| {
        if input.supplemental {
            return Event::supplement(input.prompt.into());
        }
        Event::new(
            "interrupted",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: input.prompt.into(),
            }],
        )
    });
    let supplemental_id = submitted
        .as_ref()
        .filter(|event| event.supplemental)
        .map(|event| event.id.clone());
    if let (Some(input), Some(event)) = (input, &submitted) {
        interrupted
            .user_text
            .insert(event.id.clone(), input.original.into());
        interrupted.session.events.push(event.clone());
    }
    let resuming = confirmations.is_some();
    let next = if resuming {
        "请先核对刚才审批的操作是否已经落地，然后可在本会话继续。"
    } else {
        "可以在本会话继续。"
    };
    interrupted.clear_interrupted_calls();
    interrupted.fail(format!("上次任务未正常结束。{next}"));
    store
        .begin(&active.workspace, &active.conversation, &interrupted)
        .map_err(storage_error)?;

    let turn_id = uuid::Uuid::new_v4().to_string();
    let (stop, stopped) = oneshot::channel();
    let (supplements, inbox) = mpsc::channel(8);
    if let Some(event) = submitted.filter(|event| event.supplemental) {
        supplements
            .try_send(event)
            .map_err(|_| "无法接收本轮补充内容。")?;
    }
    *desktop
        .running_turn
        .lock()
        .map_err(|_| "无法启动本轮回复。")? = Some(RunningTurn {
        id: turn_id.clone(),
        workspace: active.workspace.clone(),
        stop,
        supplements,
    });
    let _ = on_update.send(serde_json::json!({"type": "started", "turnId": turn_id}));

    let observed = Arc::new(SyncMutex::new(ObservedTurn::default()));
    let progress = observed.clone();
    let original = input
        .filter(|input| !input.supplemental)
        .map(|input| input.original.to_owned());
    let file_scope = active.file_scope.clone();
    // 先在后端保存事件和临时文字，再向 WebView 通知。这样中断后仍能恢复已接收的信息。
    let observer = TurnObserver::new(move |update| {
        if let Ok(mut progress) = progress.lock() {
            match update {
                TurnUpdate::Step { .. } => progress.partial = None,
                TurnUpdate::Reasoning { .. } => progress.reasoned = true,
                TurnUpdate::PreparingTool { .. } => {}
                TurnUpdate::Retrying { .. } => {
                    progress.partial = None;
                    progress.last_file_payload = None;
                }
                TurnUpdate::FileWritePayload => progress.last_file_payload = Some(Instant::now()),
                TurnUpdate::Text { agent, delta } => {
                    let (_, text) = progress
                        .partial
                        .get_or_insert_with(|| (agent.into(), String::new()));
                    text.push_str(delta);
                }
                TurnUpdate::Event { event } => {
                    if event.author != "user" || event.supplemental {
                        progress.partial = None;
                    }
                    if event.supplemental {
                        progress.last_file_payload = None;
                    }
                    progress.events.push(event.clone());
                }
            }
        }
        // 这个信号用于桌面后端计时，到这里即可结束处理。
        if matches!(update, TurnUpdate::FileWritePayload) {
            return;
        }
        if let TurnUpdate::Event { event } = update
            && event.author == "user" && !event.supplemental
        {
            let mut event = event.clone();
            show_user_text(&mut event, original.as_deref());
            let _ = on_update.send(serde_json::json!({"type": "event", "event": event}));
        } else if let Ok(data) = serde_json::to_value(&update) {
            let _ = on_update.send(data);
        }
        if let TurnUpdate::Event { event } = update
            && event.content.iter().any(|item| {
                matches!(item, ContentItem::ToolResult { name, status: ToolResultStatus::Success, .. }
                    if matches!(name.as_str(), "write_file" | "delete_files" | "export_sandbox_file"))
            })
            && let Some(scope) = &file_scope
            && let Ok(action) = scope.latest_undo()
        {
            let _ = on_update.send(serde_json::json!({"type": "undo", "action": action}));
        }
    }).with_supplements(inbox);
    let uses_saved_connection = model_api.is_some();
    let operation = async {
        let workflow = team.runner.run_observed(
            &active.conversation.session.session_id,
            input
                .filter(|input| !input.supplemental)
                .map(|input| input.prompt),
            confirmations,
            Some(observer),
        );
        match model_api {
            Some(api) => api.scope(workflow).await,
            None => workflow.await,
        }
    };
    let outcome = tokio::select! {
        biased;
        outcome = run_with_deadline(operation, timeout, &observed) => Some(outcome),
        _ = stopped => None,
    };
    if let Ok(mut running) = desktop.running_turn.lock() {
        running.take();
    }
    let mut progress = observed
        .lock()
        .map(|mut progress| std::mem::take(&mut *progress))
        .unwrap_or_default();
    let mut conversation = match outcome {
        Some(Ok(Ok(result))) => Conversation {
            session: result.context.session,
            preferences: Some(active.preferences),
            output: result.output,
            user_text: active.conversation.user_text.clone(),
            stopped: false,
            pending: if result.status == AgentStatus::PendingConfirmation {
                result.pending_tool_calls
            } else {
                Vec::new()
            },
            error: None,
            verification_warning: None,
            verified_files: Vec::new(),
            source_warning: None,
            reasoned_turns: active.conversation.reasoned_turns.clone(),
            approval_id: None,
        },
        outcome => {
            if !progress.events.is_empty() {
                if input.is_none() || progress.events.iter().any(|event| event.author == "user") {
                    interrupted.session.events = active.conversation.session.events.clone();
                    interrupted.user_text = active.conversation.user_text.clone();
                }
                interrupted.session.events.append(&mut progress.events);
            }
            interrupted.clear_interrupted_calls();
            if outcome.is_none() {
                interrupted.stopped = true;
                interrupted.error = None;
                if let Some((agent, text)) = progress.partial
                    && !text.trim().is_empty()
                {
                    interrupted.session.events.push(Event::new(
                        "stopped",
                        agent,
                        vec![ContentItem::Message {
                            role: "assistant".into(),
                            content: text,
                        }],
                    ));
                }
                interrupted
            } else {
                let error = if let Some(Ok(Err(error))) = outcome {
                    if uses_saved_connection {
                        eprintln!("Agent workflow failed with the saved model connection.");
                    } else {
                        eprintln!("Agent workflow failed: {error:#}");
                    }
                    if error.is::<mika::llm::stream::OutputLimitReached>() {
                        "模型输出达到长度上限，长文件未完整生成。可以缩小范围或拆分文件后继续。"
                    } else if error.is::<mika::agent::runtime::StepLimitReached>() {
                        "本轮达到执行步数上限。已完成的操作保留，可在当前会话继续。"
                    } else if error.is::<mika::llm::stream::StreamInterrupted>() {
                        "模型连接中断，重试后仍未收到完整回复。已完成的操作保留。"
                    } else {
                        "任务执行失败，请检查模型和工具服务配置。"
                    }
                } else {
                    "任务超过等待时间。"
                };
                interrupted.fail(format!("{error}{next}"));
                interrupted
            }
        }
    };
    if let Some(input) = input
        && let Some(event) =
            conversation
                .session
                .events
                .iter()
                .rfind(|event| match &supplemental_id {
                    Some(id) => &event.id == id,
                    None => event.author == "user" && !event.supplemental,
                })
    {
        conversation
            .user_text
            .insert(event.id.clone(), input.original.into());
    }
    if let Some(event) = conversation
        .session
        .events
        .iter()
        .rfind(|event| event.author == "user")
    {
        if progress.reasoned && !conversation.reasoned_turns.contains(&event.id) {
            conversation.reasoned_turns.push(event.id.clone());
        }
    }
    if conversation.pending.is_empty() && !conversation.stopped {
        let scope = desktop.scope(&active.workspace).ok();
        verify_sources(&mut conversation);
        verify_deliverable(scope.as_ref(), &mut conversation);
    }
    if (conversation.stopped
        || conversation.verification_warning.is_some()
        || conversation.source_warning.is_some())
        && let Err(error) = team.runner.restore(conversation.session.clone()).await
    {
        eprintln!("Failed to restore turn history: {error:#}");
        conversation.fail(format!("任务历史保存失败。{next}"));
    }
    if let Err(error) = store.finish(&conversation) {
        eprintln!("Failed to save turn: {error:#}");
        conversation.fail(format!("任务历史保存失败。{next}"));
    }
    conversation.refresh_approval();
    active.conversation = conversation;
    Ok(())
}

fn notify_turn_end(window: &WebviewWindow, conversation: &Conversation) {
    if !conversation.stopped
        && conversation.pending.is_empty()
        && matches!(window.is_focused(), Ok(false))
    {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mika::{
        agent::{ToolResultStatus, event::ToolCall},
        application::Workspace,
    };

    #[test]
    fn deadline_extension_requires_recent_file_payload_and_respects_hard_limit() {
        let base = Instant::now();
        let hard = base + Duration::from_secs(60);
        let recent = base + Duration::from_secs(20);
        assert_eq!(active_file_deadline(None, recent, hard), None);
        assert_eq!(
            active_file_deadline(Some(base), recent, hard),
            Some(base + FILE_PAYLOAD_IDLE)
        );
        assert_eq!(
            active_file_deadline(Some(base), base + FILE_PAYLOAD_IDLE, hard),
            None
        );
        assert_eq!(
            active_file_deadline(
                Some(hard - Duration::from_secs(1)),
                hard - Duration::from_secs(1),
                hard
            ),
            Some(hard)
        );
        assert_eq!(
            active_file_deadline(Some(hard - Duration::from_secs(1)), hard, hard),
            None
        );
    }

    #[test]
    fn rejected_write_does_not_replace_discussion_or_hide_a_delivery_failure_reply() {
        for (request, expected_missing_file) in [
            ("我觉得这样实现会快点，直接边输入边做", false),
            ("请把这个算法保存为 main_stream.cpp", true),
        ] {
            let answer = "边读边处理可省掉输入数组，输出仍是 O(n²)。";
            let mut conversation = Conversation::default();
            conversation.session.events.extend([
                Event::new(
                    "turn",
                    "user",
                    vec![ContentItem::Message {
                        role: "user".into(),
                        content: request.into(),
                    }],
                ),
                Event::new(
                    "turn",
                    "assistant",
                    vec![ContentItem::ToolCall(ToolCall {
                        tool_call_id: "write".into(),
                        name: "write_file".into(),
                        arguments: serde_json::json!({"file_path": "main_stream.cpp"}),
                    })],
                ),
                Event::new(
                    "turn",
                    "tool",
                    vec![ContentItem::ToolResult {
                        tool_call_id: "write".into(),
                        name: "write_file".into(),
                        status: ToolResultStatus::Error,
                        content: "用户拒绝了写入。".into(),
                    }],
                ),
                Event::new(
                    "turn",
                    "assistant",
                    vec![ContentItem::Message {
                        role: "assistant".into(),
                        content: answer.into(),
                    }],
                ),
            ]);
            conversation.output = Some(answer.into());
            verify_deliverable(None, &mut conversation);
            assert_eq!(conversation.output.as_deref(), Some(answer));
            assert_eq!(conversation.session.events.len(), 4);
            assert_eq!(
                conversation.verification_warning.is_some(),
                expected_missing_file
            );
            if let Some(warning) = conversation.verification_warning {
                assert!(warning.contains("main_stream.cpp"));
            }
        }
    }

    #[test]
    fn file_delivery_requires_successful_write_in_this_turn_and_file_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(root.path(), &[]).unwrap();
        let mut conversation = Conversation::default();
        conversation.session.events.push(Event::new(
            "turn",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: "把实验报告保存为 report.md".into(),
            }],
        ));
        conversation.output = Some("已保存为 report.md".into());
        verify_deliverable(Some(&workspace), &mut conversation);
        assert!(conversation.verification_warning.is_some());
        conversation.session.events.push(Event::new(
            "turn",
            "coder",
            vec![
                ContentItem::ToolCall(ToolCall {
                    tool_call_id: "write".into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({"file_path": "report.md"}),
                }),
                ContentItem::ToolResult {
                    tool_call_id: "write".into(),
                    name: "write_file".into(),
                    status: ToolResultStatus::Success,
                    content: "written".into(),
                },
            ],
        ));
        verify_deliverable(Some(&workspace), &mut conversation);
        assert!(conversation.verification_warning.is_some());
        std::fs::write(root.path().join("report.md"), "test").unwrap();
        conversation.verification_warning = None;
        verify_deliverable(Some(&workspace), &mut conversation);
        assert!(conversation.verification_warning.is_none());
    }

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
