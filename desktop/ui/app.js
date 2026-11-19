"use strict";

const ui = Object.fromEntries(Array.from(document.querySelectorAll("[id]"), node => [node.id, node]));
const bridge = window.__TAURI__?.core;
const featureNames = ["code", "skills", "memory", "audio"];
let snapshot = null;
let operation = "";
let failure = "";
let liveStatus = "";
let liveMessage = null;
let lastFinished = null;
let deleteTarget = null;

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function updateControls() {
  const active = snapshot?.active;
  const pending = active?.pending.length > 0;
  const writing = active?.pending.some(entry => entry.tool_call.name === "write_file");
  ui["choose-workspace"].disabled = Boolean(operation || !snapshot);
  ui["new-session"].disabled = Boolean(operation || !active?.can_run);
  ui["open-settings"].disabled = Boolean(operation || !snapshot);
  ui["close-settings"].disabled = Boolean(operation);
  ui["choose-skills"].disabled = Boolean(operation);
  ui["save-settings"].disabled = Boolean(operation);
  for (const feature of featureNames) {
    ui[`feature-${feature}`].disabled = Boolean(operation || (feature === "audio" && !snapshot?.audio_configured));
  }
  for (const button of ui.sessions.querySelectorAll("button")) button.disabled = Boolean(operation);
  ui["confirm-delete"].disabled = Boolean(operation);
  ui["cancel-delete"].disabled = Boolean(operation);
  ui.message.disabled = Boolean(operation || !active?.can_run || !snapshot.credentials_ready || pending || active.error);
  ui.send.disabled = ui.message.disabled || !ui.message.value.trim();
  ui.composer.hidden = pending;
  ui["composer-resize"].hidden = pending;
  const radios = Array.from(ui["approval-calls"].querySelectorAll("input"));
  for (const input of radios) input.disabled = Boolean(operation);
  ui["submit-decisions"].disabled = Boolean(operation || !pending || radios.filter(input => input.checked).length !== active.pending.length);
  const state = !operation && (active?.error ? "failed" : active?.id && active.id === lastFinished ? "done" : "");
  ui.status.dataset.state = state || "";
  ui.status.textContent = liveStatus || operation || (
    pending ? (writing ? "等待写入审批 · 尚未生成文件" : "等待工具审批")
      : state === "failed" ? "任务失败" : state === "done" ? "本轮任务已结束 · 可查看结果"
      : active && !active.can_run ? "工作区不可用 · 可查看历史" : active ? "就绪" : "尚未选择工作区"
  );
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
    ["导入文件到沙箱", active?.tools?.includes("upload_file") ? "已启用" : "沙箱连接后可用"],
    ["代码沙箱", statusFor("code", active?.code, "待连接", "Podman 不可用")],
    ["技能", !prefs.skills ? "关闭" : active?.unavailable.includes("技能") ? "目录不可用" : active?.skills ? `${active.skills} 项` : "待安装技能"],
    ["长期记忆", statusFor("memory", active?.memory, "待初始化")],
    ["音频", statusFor("audio", snapshot.audio_configured, "待初始化", "缺少模型配置")],
    ["费用 MCP", active?.mcp.includes("expense_mcp_server") ? "已连接" : "待连接"],
    ["维基百科 MCP", active?.mcp.includes("wikipedia_mcp_server") ? "已连接" : "待连接"],
  ]) {
    const row = element("li", undefined, "capability");
    const enabled = ["已启用", "已连接"].includes(status) || status.endsWith(" 项");
    row.append(element("span", name), element("span", status, enabled ? "enabled" : ""));
    ui.capabilities.append(row);
  }
}

function message(author, content, role) {
  const entry = element("article", undefined, role === "user" ? "message user" : "message");
  entry.append(element("h3", role === "user" ? "你" : author), element("pre", content));
  return entry;
}

function trace(title, content) {
  const entry = element("details", undefined, "trace");
  entry.append(element("summary", title), element("pre", content));
  return entry;
}

function eventNodes(event) {
  const fragment = document.createDocumentFragment();
  for (const item of event.content) {
    if (item.type === "message" && item.content) {
      fragment.append(message(event.author, item.content, item.role));
    } else if (item.type === "tool_call") {
      const title = item.name === "transfer_to_agent"
        ? `转交给 ${item.arguments?.agent_name ?? "其他 Agent"}`
        : `${event.author} · ${item.name}`;
      fragment.append(trace(title, JSON.stringify(item.arguments, null, 2)));
    } else if (item.type === "tool_result") {
      if (item.name === "write_file") {
        const receipt = element("p", item.content, item.status === "success" ? "file-result" : "file-result error");
        fragment.append(receipt);
        continue;
      }
      fragment.append(trace(`${item.name} · ${item.status === "success" ? "结果" : "失败"}`, item.content));
    }
  }
  return fragment;
}

function renderHistory(active) {
  const fragment = document.createDocumentFragment();
  let lastMessage;
  for (const event of active?.events ?? []) {
    fragment.append(eventNodes(event));
    for (const item of event.content) {
      if (item.type === "message" && item.content) lastMessage = item.content;
    }
  }
  if (active?.output && active.output !== lastMessage) fragment.append(message("Agent", active.output));
  ui.history.replaceChildren(fragment);
  ui.empty.hidden = ui.history.childElementCount > 0;
  ui["empty-title"].textContent = active ? "开始会话" : "选择工作区";
  ui["empty-description"].textContent = snapshot?.config_error
    ? `无法读取模型配置，请检查 ${snapshot.config_dir} 下的 .env 并重启应用。`
    : snapshot && !snapshot.credentials_ready
      ? `在 ${snapshot.config_dir} 的 .env 中配置 OPENAI_API_KEY 后重启应用。`
      : active ? "在下方输入任务，Agent 会按需要调用工具或转交给专家。"
      : "从左侧选择一个文件夹，开始与 Agent 对话。";
}

function renderApproval(active) {
  ui.approval.hidden = !active?.pending.length;
  const writing = active?.pending.some(entry => entry.tool_call.name === "write_file");
  ui["approval-title"].textContent = writing ? "确认写入工作区" : "工具调用审批";
  ui["approval-description"].textContent = writing ? "文件尚未生成。确认内容和路径，选择「允许」后点击「提交审批」。" : "";
  ui["approval-description"].hidden = !writing;
  ui["approval-calls"].replaceChildren();
  (active?.pending ?? []).forEach((pending, index) => {
    const call = pending.tool_call;
    const entry = element("fieldset");
    entry.append(element("legend", call.name === "write_file" ? "写入文件" : call.name), element("pre", pending.confirmation_message));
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
  const tools = snapshot?.active?.tools ?? [];
  ui["available-tools"].textContent = tools.length ? `当前可用：${tools.join("、")}` : "选择工作区后显示实际可用工具。";
  ui["sandbox-detail"].textContent = snapshot?.active?.code
    ? "已连接。工作区文件须经审批导入，容器不会直接挂载整个工作区。"
    : !snapshot?.features.code ? "当前已关闭。" : "尚未连接。请启动 Podman 和沙箱镜像，随后保存设置以重新连接。";
  for (const feature of featureNames) ui[`feature-${feature}`].checked = Boolean(snapshot?.features[feature]);
  ui["skills-directory"].textContent = snapshot?.skills_directory ?? "";
  ui["audio-detail"].textContent = snapshot?.audio_configured
    ? "启用后可在审批通过时把音频发给配置的模型。"
    : "在 .env 中配置支持音频的 AUDIO_MODEL 后可启用。";
}

function renderError() {
  for (const [node, detail] of [[ui.error, failure || snapshot?.active?.error], [ui["settings-error"], failure]]) {
    node.textContent = detail || "";
    node.hidden = !node.textContent;
  }
}

function render() {
  const active = snapshot?.active;
  ui.model.textContent = active?.model ?? "DeepSeek";
  ui["workspace-path"].textContent = active?.workspace ?? "尚未选择文件夹";
  renderSessions(active);
  renderCapabilities(active);
  renderHistory(active);
  renderApproval(active);
  resizeComposer(composerHeight);
  renderSettings();
  renderError();
  updateControls();
  ui["chat-scroll"].scrollTop = ui["chat-scroll"].scrollHeight;
}

function removeLiveMessage() {
  liveMessage?.remove();
  liveMessage = null;
}

function liveUpdate(update) {
  if (!operation) return;
  const chat = ui["chat-scroll"];
  const follow = chat.scrollHeight - chat.scrollTop - chat.clientHeight < 80;
  if (update.type === "step") {
    removeLiveMessage();
    liveStatus = `${update.agent} 正在处理任务…`;
  } else if (update.type === "text") {
    if (!liveMessage) {
      liveMessage = message(update.agent, "");
      ui.history.append(liveMessage);
    }
    liveMessage.querySelector("pre").append(document.createTextNode(update.delta));
    liveStatus = `${update.agent} 正在回复…`;
  } else if (update.type === "event") {
    const call = update.event.content.find(item => item.type === "tool_call");
    if (call || update.event.author !== "user") removeLiveMessage();
    ui.history.append(eventNodes(update.event));
    if (call) {
      liveStatus = call.name === "transfer_to_agent"
        ? `正在转交给 ${call.arguments?.agent_name ?? "其他 Agent"}…`
        : `正在处理工具 ${call.name}…`;
    }
  }
  ui.empty.hidden = ui.history.childElementCount > 0;
  ui.status.textContent = liveStatus || operation;
  if (follow) chat.scrollTop = chat.scrollHeight;
}

async function run(command, args, label, streamed = false) {
  if (!bridge || operation) return false;
  operation = label;
  if (streamed) lastFinished = null;
  failure = "";
  renderError();
  updateControls();
  let channel;
  try {
    if (streamed) {
      channel = new bridge.Channel();
      channel.onmessage = liveUpdate;
      args.onUpdate = channel;
    }
    snapshot = await bridge.invoke(command, args);
    if (streamed && snapshot.active && !snapshot.active.error && !snapshot.active.pending.length) {
      lastFinished = snapshot.active.id;
    }
    render();
    return true;
  } catch (error) {
    failure = String(error);
    if (streamed) renderHistory(snapshot?.active);
    renderError();
    return false;
  } finally {
    if (channel) channel.onmessage = () => {};
    removeLiveMessage();
    liveStatus = "";
    operation = "";
    updateControls();
  }
}

function focusComposer(reset = false) {
  if (reset) ui.message.value = "";
  updateControls();
  if (snapshot?.active?.pending.length) ui["approval-calls"].querySelector("input")?.focus();
  else ui.message.focus();
}

ui["choose-workspace"].addEventListener("click", async () => {
  const previous = snapshot?.active?.id;
  if (await run("choose_workspace", {}, "正在选择工作区…")) focusComposer(previous !== snapshot?.active?.id);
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
ui["open-settings"].addEventListener("click", () => {
  renderSettings();
  ui["settings-error"].hidden = true;
  ui.settings.showModal();
});
ui["close-settings"].addEventListener("click", () => ui.settings.close());
ui.settings.addEventListener("cancel", event => { if (operation) event.preventDefault(); });
ui["choose-skills"].addEventListener("click", async () => {
  const draft = readFeatures();
  await run("choose_skills_directory", {}, "正在更新技能目录…");
  for (const feature of featureNames) ui[`feature-${feature}`].checked = draft[feature];
});
ui["settings-form"].addEventListener("submit", async event => {
  event.preventDefault();
  if (await run("save_features", { features: readFeatures() }, "正在保存设置…")) ui.settings.close();
});
function readFeatures() {
  return Object.fromEntries(featureNames.map(name => [name, ui[`feature-${name}`].checked]));
}

const resize = ui["composer-resize"];
let drag = null;
let composerHeight = 72;
function resizeComposer(height) {
  const maximum = Math.max(64, Math.min(420, window.innerHeight - (ui.approval.hidden ? 315 : 430)));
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

ui.message.addEventListener("input", updateControls);
ui.message.addEventListener("keydown", event => {
  if ((event.ctrlKey || event.metaKey) && event.key === "Enter" && !ui.send.disabled) {
    event.preventDefault();
    ui.composer.requestSubmit();
  }
});
ui.composer.addEventListener("submit", async event => {
  event.preventDefault();
  if (ui.send.disabled) return;
  if (await run("send_turn", { input: ui.message.value }, "Agent 正在处理任务…", true)) focusComposer(!snapshot.active?.error);
});
ui["approval-calls"].addEventListener("change", updateControls);
ui["submit-decisions"].addEventListener("click", async () => {
  const decisions = Array.from(ui["approval-calls"].querySelectorAll("input:checked"), input => ({
    tool_call_id: input.dataset.callId,
    approved: input.value === "allow",
  }));
  if (await run("confirm_turn", { approvalId: snapshot.active.approval_id, decisions }, "正在处理审批…", true)) focusComposer();
});

if (bridge) {
  run("snapshot", {}, "正在初始化…");
} else {
  failure = "无法连接桌面端 Rust 后端。";
  render();
}
