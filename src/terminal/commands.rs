//! 实现终端中的会话与工作区相关命令，以及与附件和工具交互的辅助处理。

use std::io::{self, IsTerminal, Write};

use uuid::Uuid;

use super::{HELP, Terminal, render};
use crate::{agent::ContentItem, multi_agent::AgentNode};

impl Terminal {
    pub(super) async fn command(&mut self, line: &str) -> anyhow::Result<bool> {
        let mut parts = line.split_whitespace();
        match parts.next().unwrap_or_default() {
            "/quit" | "/exit" | "/q" => return Ok(false),
            "/help" => render(HELP),
            "/new" => {
                self.session = Uuid::new_v4().to_string();
                self.usage = Default::default();
                println!("已开始新会话：{}", self.session);
            }
            "/session" => println!("{}", self.session),
            "/status" => {
                let session = self.team.runner.session(&self.session).await?;
                let events = session.as_ref().map_or(0, |s| s.events.len());
                let history_key = format!("workflow:{}:history", self.team.tree.name());
                let transfers = session
                    .as_ref()
                    .and_then(|s| s.state.get(&history_key))
                    .map_or_else(|| "[]".into(), ToString::to_string);
                println!(
                    "模型：{}\n会话：{}\n事件：{events}\n转交：{transfers}\n累计 tokens：{}\nMCP：{}\n沙箱：{}\n技能：{}\n长期记忆：{}",
                    self.team.model,
                    self.session,
                    self.usage.total_tokens,
                    if self.team.mcp.is_empty() {
                        "未连接".into()
                    } else {
                        self.team.mcp.join(", ")
                    },
                    on_off(self.team.code),
                    on_off(self.team.skills > 0),
                    on_off(self.team.memory.is_some()),
                );
            }
            "/agents" => {
                let mut text = String::from("# Agent 与转交目标\n");
                for member in &self.team.members {
                    let targets = self
                        .team
                        .tree
                        .transfer_targets(member.name)
                        .unwrap_or_default()
                        .join(", ");
                    text.push_str(&format!(
                        "- **{}**：{}。转交目标：{targets}\n",
                        member.name, member.description
                    ));
                }
                render(&text);
            }
            "/tools" => {
                let mut text = String::from("# 工具\n");
                for member in &self.team.members {
                    let mut tools = member.tools.clone();
                    if self
                        .team
                        .tree
                        .transfer_targets(member.name)
                        .is_some_and(|targets| !targets.is_empty())
                    {
                        tools.push("transfer_to_agent".into());
                    }
                    text.push_str(&format!("- **{}**：{}\n", member.name, tools.join(", ")));
                }
                render(&text);
            }
            "/history" => {
                let count = parts
                    .next()
                    .map(str::parse::<usize>)
                    .transpose()?
                    .unwrap_or(20);
                let session = self.team.runner.session(&self.session).await?;
                let events = session.as_ref().map_or(&[][..], |s| s.events.as_slice());
                if events.is_empty() || count == 0 {
                    println!("没有可显示的事件。");
                }
                for event in &events[events.len().saturating_sub(count)..] {
                    println!("[{}]", event.author);
                    for item in &event.content {
                        match item {
                            ContentItem::Message { role, content } => {
                                println!("{role}：{}", preview(content, 500))
                            }
                            ContentItem::ToolCall(call) => println!(
                                "调用 {}：{}",
                                call.name,
                                preview(&call.arguments.to_string(), 200)
                            ),
                            ContentItem::ToolResult {
                                name,
                                status,
                                content,
                                ..
                            } => println!("结果 {name} ({status:?})：{}", preview(content, 200)),
                        }
                    }
                }
            }
            "/remember" | "/save" => {
                let Some(memory) = &self.team.memory else {
                    println!("长期记忆未启用。设置 AGENT_MEMORY=1 后重启。");
                    return Ok(true);
                };
                if let Some(session) = self.team.runner.session(&self.session).await?
                    && !session.events.is_empty()
                {
                    match memory.save(&session.events).await? {
                        Some(id) => println!("已保存记忆：{id}"),
                        None => println!("本次没有新增记忆。"),
                    }
                } else {
                    println!("当前会话没有可保存的内容。");
                }
            }
            "/clear" => {
                if io::stdout().is_terminal() {
                    print!("\x1b[2J\x1b[H");
                    io::stdout().flush()?;
                }
                self.banner();
            }
            other => println!("未知命令 {other}。输入 /help 查看帮助。"),
        }
        Ok(true)
    }
}

fn on_off(enabled: bool) -> &'static str {
    if enabled { "开启" } else { "关闭" }
}

fn preview(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result.replace('\n', " ")
}
