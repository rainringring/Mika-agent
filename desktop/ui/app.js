"use strict";

const ui = Object.fromEntries(Array.from(document.querySelectorAll("[id]"), node => [node.id, node]));
const bridge = window.__TAURI__?.core;
const featureNames = ["code", "skills", "memory", "audio"];
const modelSaveLabel = "正在验证并保存模型配置…";
const artifactTools = new Set(["write_file", "export_sandbox_file"]);
const hostTools = new Set(["execute_host_powershell", "open_wechat", "open_desktop_app"]);
const toolLabels = {
  create_tasks: "更新任务计划",
  reflection: "检查任务进度",
  list_files: "查看目录",
  read_file: "读取文件",
  write_file: "写入文件",
  delete_files: "删除文件",
  export_sandbox_file: "导出文件",
  upload_file: "导入沙箱",
  execute_python: "执行沙箱 Python",
  bash_tool: "执行沙箱 Bash",
  execute_host_powershell: "执行本机 PowerShell",
  open_wechat: "打开微信",
  open_desktop_app: "打开桌面应用",
  open_browser: "打开浏览器",
  load_skill: "加载技能",
  web_search: "搜索网页",
};
let snapshot = null;
let operation = "";
let operationDone = Promise.resolve();
let failure = "";
let liveStatus = "";
let liveMessage = null;
let lastFinished = null;
let deleteTarget = null;
let undoTarget = null;
let undoNotice = "";
let undoBusy = false;
let liveTrace = null;
let runningStream = null;
let editDraft = null;
let supplementNotice = "";

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

// 统一根据活动会话、运行状态、审批和撤回状态更新控件。
function updateControls() {
  const active = snapshot?.active;
  const busy = Boolean(operation) || undoBusy;
  const streaming = Boolean(runningStream);
  const canSupplement = Boolean(runningStream?.turnId) && !runningStream.stopping && !undoBusy;
  const pendingCount = active?.pending.length ?? 0;
  const pending = pendingCount > 0;
  const readOnly = active?.preferences.permission === "read_only";
  const canUseWorkspace = Boolean(active?.can_run);
  const sendBlock = composerBlock(active);
  ui["choose-workspace"].disabled = busy || !snapshot;
  ui["new-session"].disabled = busy || !canUseWorkspace;
  ui["open-settings"].disabled = busy || !snapshot;
  ui["close-settings"].disabled = busy;
  ui["choose-skills"].disabled = busy;
  ui["save-settings"].disabled = busy || pending;
  for (const id of ["model-base-url", "model-name", "model-api-key", "save-model-connection", "use-environment"]) {
    ui[id].disabled = busy || pending;
  }
  ui["save-model-connection"].textContent = operation === modelSaveLabel ? "正在验证…" : "保存模型配置";
  ui["permission-mode"].disabled = busy || pending || !canUseWorkspace;
  ui["reasoning-level"].disabled = ui["permission-mode"].disabled || !snapshot?.reasoning_supported;
  ui["reversible-only"].disabled = ui["permission-mode"].disabled;
  ui["reasoning-level"].title = snapshot?.reasoning_supported ? "仅修改当前会话" : "当前模型未开放可调推理强度";
  for (const feature of featureNames) {
    ui[`feature-${feature}`].disabled = busy || (feature === "audio" && !snapshot?.audio_configured);
  }
  for (const button of ui.sessions.querySelectorAll("button")) button.disabled = busy;
  ui["confirm-delete"].disabled = busy;
  ui["cancel-delete"].disabled = busy;
  ui["undo-operation"].hidden = !active;
  ui["undo-operation"].disabled = undoBusy;
  ui["confirm-undo"].disabled = undoBusy;
  ui["cancel-undo"].disabled = undoBusy;
  ui.message.disabled = streaming ? !canSupplement : busy;
  ui.message.placeholder = streaming
    ? "补充本轮要求… Enter 发送，Shift + Enter 换行"
    : pending ? "可以补充要求并重新规划，或继续审批"
      : "描述任务… Enter 发送，Shift + Enter 换行";
  ui["choose-attachments"].disabled = busy || pending || !canUseWorkspace || readOnly || (active?.attachments.length ?? 0) >= 8;
  ui["choose-attachments"].title = readOnly
    ? "导入附件会在工作区创建副本，请先切换权限模式"
    : "添加文档或数据文件，副本会保存在工作区";
  for (const button of ui["attachment-list"].querySelectorAll("button")) button.disabled = busy || pending;
  ui["attachment-list"].hidden = pending || !active?.attachments.length;
  const canSend = streaming ? canSupplement && !runningStream.submission : !busy && !sendBlock;
  ui.send.disabled = !canSend || !ui.message.value.trim();
  ui.send.textContent = streaming ? "补充任务" : pending ? "补充并重新规划" : "发送";
  ui["stop-generation"].hidden = !streaming;
  ui["stop-generation"].disabled = !runningStream?.turnId || runningStream.stopping;
  ui["stop-generation"].textContent = runningStream?.stopping ? "正在停止…" : "停止";
  ui["supplement-notice"].textContent = supplementNotice;
  ui["supplement-notice"].hidden = !supplementNotice;
  ui["stop-pending"].disabled = busy || !pending;
  ui.approval.hidden = !pending || streaming;
  ui["edit-notice"].hidden = !editDraft || streaming;
  ui["cancel-edit"].disabled = busy || pending;
  for (const button of ui.history.querySelectorAll("[data-edit-message]")) {
    button.disabled = busy || pending || Boolean(sendBlock);
  }
  const showNotice = !busy && !pending && Boolean(sendBlock);
  ui["composer-notice"].hidden = !showNotice;
  if (ui["composer-help"].textContent !== sendBlock) ui["composer-help"].textContent = sendBlock;
  ui["retry-startup"].hidden = Boolean(snapshot || !failure || !bridge);

  const radios = [...ui["approval-calls"].querySelectorAll("input")];
  for (const input of radios) input.disabled = busy;
  ui["submit-decisions"].disabled = busy || !pending || radios.filter(input => input.checked).length !== pendingCount;
  const [status, state] = chatStatus(active);
  ui.status.dataset.state = state;
  if (ui.status.textContent !== status) ui.status.textContent = status;
}

function composerBlock(active) {
  if (!snapshot) return "初始化后可以发送消息。";
  if (!active) return "选择工作区后可以发送消息。";
  if (!active.can_run) return "工作区不可用，请重新选择文件夹。";
  if (!snapshot.credentials_ready) return "请在「设置 → 模型连接」中配置 API 密钥。";
  return "";
}

function chatStatus(active) {
  if (undoBusy) return ["正在撤回文件操作…", ""];
  if (operation) return [liveStatus || operation, ""];
  if (undoNotice) return [undoNotice, "done"];
  if (active?.pending.length) {
    const writing = active.pending.some(entry => artifactTools.has(entry.tool_call.name));
    return [writing ? "等待写入审批 · 尚未生成文件" : "等待工具审批", ""];
  }
  const verified = active?.verified_files.length > 0;
  if (active?.error) return [verified ? "文件已落盘 · 后续步骤中断" : "本轮执行中断 · 可继续", "failed"];
  if (active?.stopped) return ["已停止生成", ""];
  if (active?.verification_warning) return [verified ? "部分产物已落盘" : "缺少产物落盘证据", "failed"];
  if (active?.source_warning) return ["来源待核验", "failed"];
  if (!snapshot) return [failure ? "初始化失败" : "正在初始化", failure ? "failed" : ""];
  if (!active) return ["尚未选择工作区", ""];
  if (!active.can_run) return ["工作区不可用 · 可查看历史", ""];
  if (!snapshot.credentials_ready) return ["等待模型配置", ""];
  if (active.id === lastFinished) return [verified ? "文件已落盘 · 本轮回复结束" : "本轮回复结束", "done"];
  return ["就绪", ""];
}

function renderSessions(active) {
  ui.sessions.replaceChildren();
  const sessions = snapshot?.sessions ?? [];
  if (!sessions.length) {
    ui.sessions.append(element("p", "发送第一条消息后，会话会出现在这里。", "muted"));
  }
  for (const session of sessions) {
    const row = element("div", undefined, "session-row");
    const entry = element("button", undefined, "session-button");
    entry.type = "button";
    entry.dataset.sessionId = session.id;
    entry.title = session.workspace;
    if (session.id === active?.id) entry.setAttribute("aria-current", "true");
    const folder = session.workspace.split(/[\\/]/).filter(Boolean).at(-1) ?? session.workspace;
    entry.append(element("span", session.title), element("small", session.waiting ? `${folder} · 待审批` : folder));
    const remove = element("button", "删除", "session-delete");
    remove.type = "button";
    remove.dataset.deleteSessionId = session.id;
    remove.setAttribute("aria-label", `删除会话 ${session.title}`);
    row.append(entry, remove);
    ui.sessions.append(row);
  }
  ui["chat-title"].textContent = sessions.find(session => session.id === active?.id)?.title ?? "会话";
}

function renderCapabilities(active) {
  ui.capabilities.replaceChildren();
  const prefs = snapshot?.features;
  if (!prefs) {
    ui.capabilities.append(element("li", "等待初始化", "muted"));
    return;
  }
  const statusFor = (feature, enabled, idle, missing = "初始化失败") => {
    if (!prefs[feature]) return "关闭";
    if (!active?.can_run) return idle;
    return enabled ? "已启用" : missing;
  };
  for (const [name, status] of [
    ["文件读取与交付", active?.tools?.includes("write_file") ? "已启用" : "待初始化"],
    ...(active ? [["打开桌面应用", "按次确认"]] : []),
    ...(active?.preferences.permission === "full_access" ? [["本机 PowerShell", active.tools.includes("execute_host_powershell") ? "按次确认" : "仅可撤回模式限制"]] : []),
    ["导入文件到沙箱", active?.tools?.includes("upload_file") ? "已启用" : "沙箱连接后可用"],
    ["代码沙箱", active?.code ? "按需启动" : statusFor("code", false, "选择工作区后可用", "工具不可用")],
    ["技能", !prefs.skills ? "关闭" : active?.unavailable.includes("技能") ? "目录不可用" : active?.skills ? `${active.skills} 项` : "待安装技能"],
    ["长期记忆", active?.memory && !active.preferences.allow_irreversible
      ? "仅检索" : statusFor("memory", active?.memory, "待初始化")],
    ["音频", statusFor("audio", snapshot.audio_configured, "待初始化", "缺少模型配置")],
    ["费用 MCP", active?.mcp.includes("expense_mcp_server") ? "已连接" : "待连接"],
    ["维基百科 MCP", active?.mcp.includes("wikipedia_mcp_server") ? "已连接" : "待连接"],
  ]) {
    const row = element("li", undefined, "capability");
    const enabled = ["已启用", "已连接", "按需启动"].includes(status) || status.endsWith(" 项");
    row.append(element("span", name), element("span", status, enabled ? "enabled" : ""));
    ui.capabilities.append(row);
  }
}

function message(author, content, role, event) {
  const entry = element("article", undefined, role === "user" ? "message user" : "message");
  const header = element("header", undefined, "message-header");
  const title = role === "user" ? (event?.supplemental ? "你 · 补充任务" : "你")
    : event?.execution_id === "stopped" ? author + " · 已停止" : author;
  header.append(element("h3", title));
  if (content) {
    const actions = element("div", undefined, "message-actions");
    const copy = element("button", "复制");
    copy.type = "button";
    copy.title = "复制原文";
    copy.addEventListener("click", () => copyMessage(copy, content));
    actions.append(copy);
    if (role === "user" && event) {
      const edit = element("button", "编辑");
      edit.type = "button";
      edit.title = "编辑后从这条消息重新发送";
      edit.dataset.editMessage = event.id;
      edit.disabled = Boolean(operation);
      edit.addEventListener("click", () => beginMessageEdit(event.id, content));
      actions.append(edit);
    }
    header.append(actions);
  }
  const body = element("div", undefined, "markdown");
  renderMarkdown(body, content);
  entry.append(header, body);
  return entry;
}

async function copyMessage(button, text) {
  try {
    await navigator.clipboard.writeText(text);
    button.textContent = "已复制";
    setTimeout(() => { button.textContent = "复制"; }, 1400);
  } catch {
    failure = "无法访问系统剪贴板。";
    renderError();
  }
}

function beginMessageEdit(id, content) {
  if (operation || snapshot?.active?.pending.length) return;
  editDraft = { id, previous: editDraft?.previous ?? ui.message.value };
  ui.message.value = content;
  focusComposer();
}

function trace(title, content) {
  const entry = element("details", undefined, "trace");
  entry.append(element("summary", title), element("pre", compact(content, 12000)));
  return entry;
}

function compact(text, limit = 100) {
  return text.length <= limit ? text : text.slice(0, limit) + "…";
}

function traceGroup(container, id, expanded = false) {
  const entry = element("details", undefined, "trace workflow");
  const summary = element("summary", "执行过程");
  const steps = element("div", undefined, "workflow-steps");
  entry.dataset.turnId = id;
  entry.open = expanded;
  entry.append(summary, steps);
  container.append(entry);
  return { entry, summary, steps, calls: new Map(), highlight: "", count: 0, reasoned: false };
}

function markReasoning(group) {
  if (!group || group.reasoned) return;
  group.reasoned = true;
  group.steps.prepend(element("p", "模型进入推理阶段。"));
}

function traceStatus(group, stage) {
  if (!group) return;
  group.summary.textContent = ["执行过程", stage || group.highlight, group.count ? `${group.count} 次工具调用` : ""].filter(Boolean).join(" · ");
}

function toolCaption(item) {
  const args = item.arguments ?? {};
  if (item.name === "transfer_to_agent") return `转交给 ${args.agent_name ?? "其他 Agent"}`;
  if (item.name === "create_tasks" && Array.isArray(args.tasks)) {
    const next = args.tasks.find(task => task.status === "in_progress") ?? args.tasks.find(task => task.status === "pending");
    if (typeof next?.content === "string") return `计划 · ${compact(next.content)}`;
  }
  const label = toolLabels[item.name] ?? item.name;
  const target = args.file_path ?? args.path ?? args.workspace_path ?? args.id;
  return typeof target === "string" ? `${label} ${compact(target)}` : label;
}

// 正式会话事件从这里进入界面，工具调用及结果按执行记录展示。
function appendEvent(container, group, event, expanded = new Set(), active = null) {
  if (event.author === "user") group = null;
  for (const item of event.content) {
    if (item.name === "final_answer") continue;
    if (item.type === "message" && item.content) {
      container.append(message(event.author, item.content, item.role, event));
      if (item.role === "user") group = traceGroup(container, event.id, expanded.has(event.id));
    } else if (item.type === "tool_call") {
      group ??= traceGroup(container, event.id, expanded.has(event.id));
      const caption = toolCaption(item);
      const detail = trace(`${caption} · ${event.author}`, JSON.stringify(item.arguments ?? {}, null, 2));
      group.steps.append(detail);
      group.calls.set(item.tool_call_id, { detail, caption });
      group.highlight = caption;
      group.count++;
      traceStatus(group);
    } else if (item.type === "tool_result") {
      group ??= traceGroup(container, event.id, expanded.has(event.id));
      const call = group.calls.get(item.tool_call_id);
      const success = item.status === "success";
      const caption = `${call?.caption ?? toolLabels[item.name] ?? item.name} · ${success ? "成功" : "失败"}`;
      const output = compact(item.content ?? "", 12000);
      if (call) {
        call.detail.querySelector("summary").textContent = caption;
        call.detail.append(element("pre", output));
      } else {
        group.steps.append(trace(caption, output));
      }
      group.highlight = success && item.name === "reflection"
        ? compact(output.replace(/^Reflection recorded(?: \(REPLAN NEEDED\))?:\s*/, "").split("\n")[0])
        : caption;
      traceStatus(group);
      if (success && artifactTools.has(item.name)) {
        const receipt = element("div", output, "file-result");
        const directory = active?.artifact_directories[item.tool_call_id];
        if (directory) {
          const link = element("a", "打开所在目录");
          link.href = "#";
          link.title = directory;
          link.addEventListener("click", event => {
            event.preventDefault();
            openDesktopLink("open_artifact_directory", { sessionId: active.id, toolCallId: item.tool_call_id });
          });
          receipt.append(element("br"), link);
        }
        container.append(receipt);
      }
    }
  }
  return group;
}

function renderHistory(active) {
  const expanded = new Set(Array.from(ui.history.querySelectorAll(".workflow[open]"), node => node.dataset.turnId));
  const fragment = document.createDocumentFragment();
  let lastMessage;
  let group = null;
  const reasoned = new Set(active?.reasoned_turns ?? []);
  const finish = current => {
    if (current && !current.count && !current.steps.childElementCount) current.entry.remove();
  };
  for (const event of active?.events ?? []) {
    if (event.author === "user") finish(group);
    group = appendEvent(fragment, group, event, expanded, active);
    if (event.author === "user" && reasoned.has(event.id)) {
      markReasoning(group);
      traceStatus(group, "已回复");
    }
    for (const item of event.content) {
      if (item.type === "message" && item.content) lastMessage = item.content;
    }
  }
  if (active?.pending.length) traceStatus(group, "等待工具审批");
  else finish(group);
  liveTrace = group?.entry.parentNode ? group : null;
  if (active?.output && active.output !== lastMessage) fragment.append(message("Agent", active.output));
  if ((active?.verification_warning || active?.error) && active.verified_files?.length) {
    fragment.append(element("p", "已确认落盘：" + active.verified_files.join("、"), "file-result"));
  }
  ui.history.replaceChildren(fragment);
  ui.empty.hidden = ui.history.childElementCount > 0;
  ui["empty-title"].textContent = active ? "开始会话" : "选择工作区";
  ui["empty-description"].textContent = active
    ? "在下方输入任务，Agent 会按需要调用工具或转交给专家。"
    : "从左侧选择一个文件夹，开始与 Agent 对话。";
}

function renderAttachments(active) {
  ui["attachment-list"].replaceChildren();
  for (const attachment of active?.attachments ?? []) {
    const item = element("li", attachment.name);
    const remove = element("button", "移除");
    remove.type = "button";
    remove.setAttribute("aria-label", "移除附件 " + attachment.name);
    remove.addEventListener("click", () => run("remove_attachment", { path: attachment.path }, "正在移除附件…"));
    item.append(remove);
    ui["attachment-list"].append(item);
  }
}

function renderApproval(active) {
  ui.approval.hidden = !active?.pending.length;
  const writing = active?.pending.some(entry => artifactTools.has(entry.tool_call.name));
  const host = active?.pending.some(entry => hostTools.has(entry.tool_call.name));
  ui["approval-title"].textContent = host ? "确认本机操作" : writing ? "确认写入工作区" : "工具调用审批";
  ui["approval-description"].textContent = host ? "核对以下本机操作。可分别允许或拒绝，提交后才会执行。"
    : writing ? "文件尚未生成。确认内容和路径，选择「允许」后点击「提交审批」。" : "";
  ui["approval-description"].hidden = !writing && !host;
  ui["approval-calls"].replaceChildren();
  (active?.pending ?? []).forEach((pending, index) => {
    const call = pending.tool_call;
    const entry = element("fieldset");
    entry.append(element("legend", artifactTools.has(call.name) ? "写入文件" : toolLabels[call.name] ?? call.name), element("pre", pending.confirmation_message));
    for (const [value, caption] of [["deny", "拒绝"], ["allow", "允许"]]) {
      const label = element("label");
      const input = element("input");
      input.type = "radio";
      input.name = `decision-${index}`;
      input.value = value;
      input.dataset.callId = call.tool_call_id;
      label.append(input, document.createTextNode(caption));
      entry.append(label);
    }
    ui["approval-calls"].append(entry);
  });
}

function renderSettings() {
  writeSettings(snapshot?.features);
  const tools = snapshot?.active?.tools ?? [];
  ui["available-tools"].textContent = tools.length ? `当前可用：${tools.join("、")}` : "选择工作区后显示实际可用工具。";
  ui["sandbox-detail"].textContent = snapshot?.active?.code
    ? "首次使用时启动已有的 Podman 虚拟机。文件导入后在独立目录处理，仅可撤回模式的沙箱使用临时目录。"
    : !snapshot?.features.code ? "当前已关闭。" : "选择工作区后可使用。首次部署需要安装 Podman 并构建本地镜像。";
  ui["skills-directory"].textContent = snapshot?.skills_directory ?? "";
  ui["audio-detail"].textContent = snapshot?.audio_configured
    ? "启用后可在审批通过时把音频发给配置的模型。"
    : "在 .env 中配置支持音频的 AUDIO_MODEL 后可启用。";
}

function renderError() {
  const active = snapshot?.active;
  const details = [active?.error, active?.verification_warning, active?.source_warning].filter(Boolean).join(" ");
  for (const [node, detail] of [[ui.error, failure || details], [ui["settings-error"], failure]]) {
    node.textContent = detail || "";
    node.hidden = !node.textContent;
  }
}

function render() {
  const active = snapshot?.active;
  ui.model.textContent = snapshot?.credentials_ready
    ? active?.model ?? snapshot.model_connection.model
    : "未配置模型";
  ui["workspace-path"].textContent = active?.workspace ?? "尚未选择文件夹";
  renderSessions(active);
  renderCapabilities(active);
  renderHistory(active);
  renderAttachments(active);
  renderApproval(active);
  renderSessionPreferences();
  resizeComposer(composerHeight);
  renderSettings();
  renderError();
  updateControls();
  ui["chat-scroll"].scrollTop = ui["chat-scroll"].scrollHeight;
}

function removeLiveMessage() {
  if (!liveMessage) return;
  clearTimeout(liveMessage.timer);
  liveMessage.entry.remove();
  liveMessage = null;
}

// 保留完整的临时 Markdown 源文本，将连续到达的增量合并后再渲染。
function appendLiveText(agent, delta) {
  if (!liveMessage) {
    const entry = message(agent, "");
    ui.history.append(entry);
    liveMessage = { entry, body: entry.querySelector(".markdown"), source: "", timer: null };
  }
  const reply = liveMessage;
  reply.source += delta;
  if (reply.timer !== null) return;
  reply.timer = setTimeout(() => {
    reply.timer = null;
    const chat = ui["chat-scroll"];
    const follow = chat.scrollHeight - chat.scrollTop - chat.clientHeight < 80;
    renderMarkdown(reply.body, reply.source);
    if (follow) chat.scrollTop = chat.scrollHeight;
  }, 65);
}

// 通过 Tauri Channel 接收 Rust 的实时更新，并根据本轮运行状态处理临时文字和正式事件。
function liveUpdate(update) {
  if (!operation) return;
  if (update.type === "undo") {
    snapshot.active.undo = update.action;
    undoNotice = "";
    return;
  }
  if (update.type === "started") {
    runningStream.turnId = update.turnId;
    if (runningStream.editMessageId) {
      const active = snapshot.active;
      const position = active.events.findIndex(event => event.id === runningStream.editMessageId);
      renderHistory({ ...active, events: active.events.slice(0, position), output: null,
        error: null, verified_files: [], verification_warning: null, pending: [] });
    }
    updateControls();
    return;
  }
  if (runningStream?.stopping) return;
  const chat = ui["chat-scroll"];
  const follow = chat.scrollHeight - chat.scrollTop - chat.clientHeight < 80;
  if (update.type === "step" || update.type === "reasoning") {
    removeLiveMessage();
    liveStatus = `${update.agent} ${update.type === "reasoning" ? "正在推理" : "正在处理任务"}…`;
    if (update.type === "reasoning") markReasoning(liveTrace);
    if (liveTrace) traceStatus(liveTrace, liveStatus);
  } else if (update.type === "retrying") {
    removeLiveMessage();
    liveStatus = `${update.agent} 正在重试模型回复…`;
    if (liveTrace) traceStatus(liveTrace, liveStatus);
  } else if (update.type === "text") {
    appendLiveText(update.agent, update.delta);
    liveStatus = `${update.agent} 正在回复…`;
    traceStatus(liveTrace, liveStatus);
  } else if (update.type === "preparing_tool") {
    liveStatus = `${update.agent} 正在准备工具参数…`;
    traceStatus(liveTrace, liveStatus);
  } else if (update.type === "event") {
    const call = update.event.content.find(item => item.type === "tool_call");
    if (call || update.event.author !== "user" || update.event.supplemental) removeLiveMessage();
    liveTrace = appendEvent(ui.history, liveTrace, update.event);
    if (update.event.supplemental) {
      runningStream.applied.add(update.event.id);
      supplementNotice = "";
      liveStatus = "已接收补充要求，正在调整任务…";
      updateControls();
    } else if (call) {
      liveStatus = toolCaption(call) + "…";
    } else if (update.event.content.some(item => item.type === "tool_result")) {
      liveStatus = liveTrace?.highlight || operation;
    }
  }
  ui.empty.hidden = ui.history.childElementCount > 0;
  ui.status.textContent = liveStatus || operation;
  if (follow) chat.scrollTop = chat.scrollHeight;
}

// 统一封装 Tauri 命令调用。流式命令额外创建 Channel，把 onmessage 连接到 liveUpdate。
async function run(command, args, label, streamed = false, onFailure = null) {
  if (!bridge || operation || undoBusy) return false;
  let settle;
  operationDone = new Promise(resolve => { settle = resolve; });
  operation = label;
  undoNotice = "";
  if (streamed) {
    lastFinished = null;
    supplementNotice = "";
    runningStream = {
      turnId: null, stopping: false, editMessageId: args.editMessageId,
      original: args.input, supplements: [], applied: new Set(), submission: null,
    };
    if (args.input !== undefined) ui.message.value = "";
  }
  failure = "";
  renderError();
  updateControls();
  let channel;
  let receivedSnapshot = false;
  try {
    if (streamed) {
      channel = new bridge.Channel();
      channel.onmessage = liveUpdate;
      args.onUpdate = channel;
    }
    snapshot = await bridge.invoke(command, args);
    receivedSnapshot = true;
    if (streamed && snapshot.active && !snapshot.active.stopped && !snapshot.active.error && !snapshot.active.verification_warning && !snapshot.active.source_warning && !snapshot.active.pending.length) {
      lastFinished = snapshot.active.id;
    }
    render();
    return true;
  } catch (error) {
    if (streamed) renderHistory(snapshot?.active);
    if (onFailure) {
      onFailure(String(error));
    } else {
      failure = String(error);
      renderError();
    }
    return false;
  } finally {
    if (channel) channel.onmessage = () => {};
    if (streamed) {
      runningStream.turnId = null;
      updateControls();
      await restoreUnappliedInput(runningStream, receivedSnapshot);
    }
    removeLiveMessage();
    liveStatus = "";
    operation = "";
    runningStream = null;
    settle();
    updateControls();
  }
}

async function restoreUnappliedInput(stream, receivedSnapshot) {
  await stream.submission;
  const delivered = new Set(receivedSnapshot ? snapshot.active?.events.map(event => event.id) : []);
  const remaining = stream.supplements.filter(item => !delivered.has(item.id)).map(item => item.text);
  if (remaining.length) supplementNotice = "本轮未处理的补充内容已保留在输入框。";
  const active = snapshot?.active;
  const restoreOriginal = !receivedSnapshot || ((active?.stopped || active?.error) && !remaining.length && !ui.message.value);
  ui.message.value = [restoreOriginal && stream.original, ...remaining, ui.message.value].filter(Boolean).join("\n\n");
}

async function submitSupplement(stream) {
  if (!stream.turnId || stream.stopping || stream.submission) return;
  const text = ui.message.value;
  ui.message.value = "";
  const item = { text, id: null };
  stream.supplements.push(item);
  stream.submission = bridge.invoke("supplement_turn", { turnId: stream.turnId, input: text })
    .then(id => {
      item.id = id;
      if (!stream.applied.has(id)) {
        supplementNotice = "补充已提交，将在 Agent 可接收时生效。";
      }
    })
    .catch(error => {
      stream.supplements.pop();
      ui.message.value = [text, ui.message.value].filter(Boolean).join("\n\n");
      supplementNotice = String(error);
    });
  updateControls();
  await stream.submission;
  stream.submission = null;
  updateControls();
}

function focusComposer(reset = false) {
  if (reset) {
    editDraft = null;
    ui.message.value = "";
    supplementNotice = "";
  }
  updateControls();
  ui.message.focus();
}

ui["choose-workspace"].addEventListener("click", async () => {
  const previous = snapshot?.active?.id;
  if (await run("choose_workspace", {}, "正在选择工作区…")) {
    focusComposer(Boolean(previous && previous !== snapshot?.active?.id));
  }
});
ui.sessions.addEventListener("click", async event => {
  const remove = event.target.closest("[data-delete-session-id]");
  if (remove) {
    deleteTarget = snapshot.sessions.find(session => session.id === remove.dataset.deleteSessionId);
    if (!deleteTarget) return;
    ui["delete-description"].textContent = `删除「${deleteTarget.title}」的本机会话记录？此操作无法撤销。`;
    ui["delete-dialog"].showModal();
    return;
  }
  const button = event.target.closest("[data-session-id]");
  if (button && button.dataset.sessionId !== snapshot?.active?.id) {
    if (await run("open_session", { id: button.dataset.sessionId }, "正在打开会话…")) focusComposer(true);
  }
});
ui["cancel-delete"].addEventListener("click", () => ui["delete-dialog"].close());
ui["delete-dialog"].addEventListener("cancel", event => { if (operation) event.preventDefault(); });
ui["delete-dialog"].addEventListener("close", () => { deleteTarget = null; });
ui["confirm-delete"].addEventListener("click", async () => {
  if (!deleteTarget) return;
  const deletingCurrent = deleteTarget.id === snapshot?.active?.id;
  const id = deleteTarget.id;
  const removed = await run("delete_session", { id }, "正在删除会话…");
  ui["delete-dialog"].close();
  if (removed && deletingCurrent) focusComposer(true);
});
ui["new-session"].addEventListener("click", async () => {
  if (await run("new_session", {}, "正在新建会话…")) focusComposer(true);
});
ui["undo-operation"].addEventListener("click", () => {
  const active = snapshot?.active;
  if (!active?.undo) {
    undoNotice = "当前工作区暂无可撤回的文件操作。";
    updateControls();
    return;
  }
  undoTarget = { ...active.undo, workspace: active.workspace };
  const action = { create: "移除新建文件", overwrite: "恢复覆盖前的文件", delete: "恢复删除的文件" }[undoTarget.kind];
  const stopping = runningStream ? "确认后会先停止当前生成。" : "";
  ui["undo-description"].textContent = `${action}「${undoTarget.path}」？${stopping}如果文件已被后续操作修改，撤回会停止。`;
  ui["undo-dialog"].showModal();
});
ui["cancel-undo"].addEventListener("click", () => ui["undo-dialog"].close());
ui["undo-dialog"].addEventListener("cancel", event => { if (undoBusy) event.preventDefault(); });
ui["undo-dialog"].addEventListener("close", () => { undoTarget = null; });
ui["confirm-undo"].addEventListener("click", async () => {
  if (!undoTarget || undoBusy || !bridge) return;
  const { id, path, workspace } = undoTarget;
  const previous = operationDone;
  undoBusy = true;
  undoNotice = "";
  failure = "";
  updateControls();
  try {
    const updated = await bridge.invoke("undo_file_operation", { operationId: id, workspace });
    await previous;
    snapshot = updated;
    lastFinished = null;
    undoNotice = `已撤回文件操作 · ${path}`;
    render();
  } catch (error) {
    await previous;
    try {
      snapshot = await bridge.invoke("snapshot");
      render();
    } catch {
      // Keep the previous snapshot if it cannot be refreshed.
    }
    failure = String(error);
    renderError();
  } finally {
    undoBusy = false;
    ui["undo-dialog"].close();
    updateControls();
  }
});
ui["open-settings"].addEventListener("click", () => {
  renderSettings();
  writeModelSettings();
  ui["feature-settings-status"].textContent = "";
  ui["settings-error"].hidden = true;
  ui.settings.showModal();
});

function writeModelSettings() {
  const connection = snapshot.model_connection;
  ui["model-base-url"].value = connection.base_url;
  ui["model-name"].value = connection.model;
  ui["model-api-key"].value = "";
  ui["model-api-key"].placeholder = connection.saved && snapshot.credentials_ready
    ? "留空保留密钥 · 更换地址时重新输入"
    : "粘贴模型服务的 API 密钥";
  ui["model-connection-status"].textContent = connection.saved
    ? snapshot.credentials_ready ? "已保存到本机" : "请重新输入密钥"
    : snapshot.credentials_ready ? "使用环境配置" : snapshot.config_error ? "环境配置读取失败" : "尚未配置";
  ui["use-environment"].hidden = !connection.saved;
  setModelSaveError("");
  ui["build-version"].textContent = `Mika v${snapshot.app_version}`;
}

ui["close-settings"].addEventListener("click", () => ui.settings.close());
ui.settings.addEventListener("cancel", event => { if (operation) event.preventDefault(); });
ui.settings.addEventListener("close", () => { ui["model-api-key"].value = ""; });
ui["choose-skills"].addEventListener("click", async () => {
  const draft = readFeatures();
  await run("choose_skills_directory", {}, "正在更新技能目录…");
  writeSettings(draft);
  updateControls();
});
ui["settings-form"].addEventListener("submit", async event => {
  event.preventDefault();
  if (await run("save_features", { features: readFeatures() }, "正在保存功能设置…")) {
    ui["feature-settings-status"].textContent = "功能设置已保存";
  }
});
ui["settings-form"].addEventListener("change", () => {
  ui["feature-settings-status"].textContent = "";
});

ui["model-connection-form"].addEventListener("submit", async event => {
  event.preventDefault();
  await saveModelSettings({
    action: "save",
    base_url: ui["model-base-url"].value.trim(),
    model: ui["model-name"].value.trim(),
    api_key: ui["model-api-key"].value.trim(),
  }, modelSaveLabel);
});
ui["model-connection-form"].addEventListener("input", () => setModelSaveError(""));

function setModelSaveError(reason) {
  const error = ui["model-save-error"];
  error.textContent = reason ? `保存失败。${reason}` : "";
  error.hidden = !reason;
}

ui["use-environment"].addEventListener("click", () =>
  saveModelSettings({ action: "use_environment" }, "正在切换到环境配置…"));

async function saveModelSettings(connection, label) {
  const featureDraft = readFeatures();
  setModelSaveError("");
  const saved = await run("save_model_connection", { connection }, label, false, setModelSaveError);
  writeSettings(featureDraft);
  if (saved) writeModelSettings();
}

function readFeatures() {
  return Object.fromEntries(featureNames.map(name => [name, ui[`feature-${name}`].checked]));
}

function writeSettings(features) {
  for (const feature of featureNames) ui[`feature-${feature}`].checked = Boolean(features?.[feature]);
}

function renderSessionPreferences() {
  const prefs = snapshot?.active?.preferences;
  ui["permission-mode"].value = prefs?.permission ?? "workspace_approval";
  ui["reasoning-level"].value = prefs?.reasoning ?? "default";
  ui["reversible-only"].checked = !prefs?.allow_irreversible;
  ui["permission-mode"].title = {
    read_only: "可读取工作区并审批使用隔离沙箱。工作区写入和导出受限。",
    workspace_approval: "工作区文件变更和隔离沙箱操作需要审批。",
    full_access: "可直接操作工作区和隔离沙箱。本机命令另行授权并审批。",
  }[ui["permission-mode"].value];
}

// 把权限与推理档位的改动保存到当前会话，再渲染命令返回的快照。
async function saveSessionPreferences(changes, confirmation = {}) {
  const active = snapshot?.active;
  if (!active) return;
  const preferences = { ...active.preferences, ...changes };
  await run("save_session_preferences", { sessionId: active.id, preferences, ...confirmation }, "正在保存会话设置…");
  renderSessionPreferences();
}

ui["permission-mode"].addEventListener("change", () => {
  const permission = ui["permission-mode"].value;
  if (permission === "full_access" && snapshot?.active?.preferences.permission !== "full_access") {
    renderSessionPreferences();
    ui["full-access-dialog"].showModal();
  } else {
    saveSessionPreferences({ permission });
  }
});
ui["reasoning-level"].addEventListener("change", () => {
  saveSessionPreferences({ reasoning: ui["reasoning-level"].value });
});
ui["reversible-only"].addEventListener("change", () => {
  if (ui["reversible-only"].checked) {
    saveSessionPreferences({ allow_irreversible: false });
  } else {
    renderSessionPreferences();
    ui["irreversible-dialog"].showModal();
  }
});
ui["cancel-irreversible"].addEventListener("click", () => ui["irreversible-dialog"].close());
ui["confirm-irreversible"].addEventListener("click", () => {
  ui["irreversible-dialog"].close();
  saveSessionPreferences({ allow_irreversible: true }, { confirmIrreversible: true });
});
ui["cancel-full-access"].addEventListener("click", () => ui["full-access-dialog"].close());
ui["confirm-full-access"].addEventListener("click", () => {
  ui["full-access-dialog"].close();
  saveSessionPreferences({ permission: "full_access" }, { confirmFullAccess: true });
});

const resize = ui["composer-resize"];
let drag = null;
let composerHeight = 72;
function resizeComposer(height) {
  const maximum = Math.max(64, Math.min(420, window.innerHeight - 350));
  composerHeight = Math.min(maximum, Math.max(64, height));
  ui.message.style.height = `${composerHeight}px`;
  resize.setAttribute("aria-valuemax", String(maximum));
  resize.setAttribute("aria-valuenow", String(composerHeight));
}
resize.addEventListener("pointerdown", event => {
  if (event.button !== 0) return;
  drag = { y: event.clientY, height: composerHeight };
  resize.setPointerCapture(event.pointerId);
});
resize.addEventListener("pointermove", event => {
  if (drag) resizeComposer(drag.height + drag.y - event.clientY);
});
resize.addEventListener("lostpointercapture", () => { drag = null; });
resize.addEventListener("keydown", event => {
  const direction = { ArrowUp: 16, ArrowDown: -16 }[event.key];
  if (!direction) return;
  event.preventDefault();
  resizeComposer(composerHeight + direction);
});
window.addEventListener("resize", () => resizeComposer(composerHeight));

async function openDesktopLink(command, args) {
  if (!bridge) return;
  try {
    await bridge.invoke(command, args);
  } catch (error) {
    failure = String(error);
    renderError();
  }
}

document.addEventListener("click", event => {
  const link = event.target.closest(".markdown a[data-web-url]");
  if (!link) return;
  event.preventDefault();
  openDesktopLink("open_message_link", { url: link.dataset.webUrl });
});

ui.message.addEventListener("input", updateControls);
ui["cancel-edit"].addEventListener("click", () => {
  if (!editDraft) return;
  ui.message.value = editDraft.previous;
  editDraft = null;
  focusComposer();
});
ui["stop-generation"].addEventListener("click", async () => {
  const stream = runningStream;
  if (!stream?.turnId || stream.stopping) return;
  stream.stopping = true;
  liveStatus = "正在停止生成…";
  updateControls();
  try {
    await bridge.invoke("stop_turn", { turnId: stream.turnId });
  } catch (error) {
    if (runningStream !== stream) return;
    stream.stopping = false;
    failure = String(error);
    liveStatus = "";
    renderError();
    updateControls();
  }
});
ui["stop-pending"].addEventListener("click", async () => {
  if (await run("cancel_pending_turn", { approvalId: snapshot.active.approval_id }, "正在停止本轮…")) {
    if (!ui.message.value) {
      const event = snapshot.active.events.findLast(event => event.author === "user");
      ui.message.value = event?.content.find(item => item.type === "message" && item.role === "user")?.content ?? "";
    }
    focusComposer();
  }
});
ui["retry-startup"].addEventListener("click", initialize);
ui["choose-attachments"].addEventListener("click", async () => {
  if (await run("choose_attachments", {}, "正在选择附件…")) focusComposer();
});
ui.message.addEventListener("keydown", event => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault();
    if (!ui.send.disabled) ui.composer.requestSubmit();
  }
});
ui.composer.addEventListener("submit", async event => {
  event.preventDefault();
  if (ui.send.disabled) return;
  if (runningStream) {
    await submitSupplement(runningStream);
    return;
  }
  const replaceApprovalId = snapshot.active.approval_id ?? undefined;
  const input = ui.message.value;
  const args = { input, editMessageId: replaceApprovalId ? undefined : editDraft?.id, replaceApprovalId };
  const label = replaceApprovalId ? "正在按补充要求重新规划…" : "Agent 正在处理任务…";
  if (await run("send_turn", args, label, true)) {
    editDraft = null;
    focusComposer();
  }
});
ui["approval-calls"].addEventListener("change", updateControls);
ui["submit-decisions"].addEventListener("click", async () => {
  const decisions = Array.from(ui["approval-calls"].querySelectorAll("input:checked"), input => ({
    tool_call_id: input.dataset.callId,
    approved: input.value === "allow",
  }));
  if (await run("confirm_turn", { approvalId: snapshot.active.approval_id, decisions }, "正在处理审批…", true)) focusComposer();
});

function initialize() {
  if (bridge) {
    run("snapshot", {}, "正在初始化…");
  } else {
    failure = "无法连接桌面端 Rust 后端。";
    render();
  }
}

initialize();
