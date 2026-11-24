//! 运行终端聊天循环，接受用户输入与审批选择，并在控制台显示结果和 token 用量。
//! Interactive terminal entry point shared by the application and workflow demos.
mod commands;
mod input;

use crate::agent::{ContentItem, context::TokenUsage, runtime::AgentStatus};
use crate::application::Team;
use std::io::{self, IsTerminal};
use uuid::Uuid;

pub const HELP: &str = "# 交互命令

- `/help` 显示帮助
- `/new` 新建会话
- `/session` 显示会话 ID
- `/status` 显示模型、会话和功能状态
- `/agents` 显示 Agent 和可转交目标
- `/tools` 显示各 Agent 的工具
- `/history [n]` 查看最近 n 条事件（默认 20）
- `/remember` 将当前会话保存为长期记忆
- `/clear` 清屏
- `/quit` 退出

行末加反斜杠可继续输入下一行。也可以直接传入问题，执行一轮后退出。
";

pub async fn run(args: Vec<String>) -> anyhow::Result<()> {
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        render(HELP);
        return Ok(());
    }
    let team = Team::build().await?;
    let mut app = Terminal {
        team,
        session: Uuid::new_v4().to_string(),
        usage: TokenUsage::default(),
    };
    let prompt = args.join(" ");
    if !prompt.trim().is_empty() {
        return app.turn(&prompt).await;
    }
    app.banner();
    while let Some(line) = input::read_input()? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match if line.starts_with('/') {
            app.command(line).await
        } else {
            app.turn(line).await.map(|()| true)
        } {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => eprintln!("执行失败：{error:#}"),
        }
    }
    Ok(())
}

struct Terminal {
    team: Team,
    session: String,
    usage: TokenUsage,
}

impl Terminal {
    fn banner(&self) {
        println!("Mika · {}\n输入 /help 查看命令。", self.team.model);
    }

    async fn turn(&mut self, prompt: &str) -> anyhow::Result<()> {
        let before = self
            .team
            .runner
            .session(&self.session)
            .await?
            .map_or(0, |session| session.events.len());
        let mut result = self
            .team
            .runner
            .run(&self.session, Some(prompt), None)
            .await?;
        let mut usage = TokenUsage::default();
        loop {
            let current = result.context.usage;
            usage.add(
                current.prompt_tokens,
                current.completion_tokens,
                current.total_tokens,
            );
            match result.status {
                AgentStatus::Complete => break,
                AgentStatus::TransferRequested => anyhow::bail!("Agent 转交未完成"),
                AgentStatus::PendingConfirmation => {
                    let confirmations = input::confirm(&result.pending_tool_calls)?;
                    result = self
                        .team
                        .runner
                        .run(&self.session, None, Some(confirmations))
                        .await?;
                }
            }
        }
        let events = result
            .context
            .session
            .events
            .get(before..)
            .unwrap_or_default();
        for event in events {
            for item in &event.content {
                if let ContentItem::ToolCall(call) = item {
                    eprintln!("[{}] 调用工具: {}", event.author, call.name);
                }
            }
        }
        let speaker = events
            .iter()
            .rev()
            .find(|event| {
                event.content.iter().any(
                    |item| matches!(item, ContentItem::Message { role, .. } if role == "assistant"),
                )
            })
            .map_or("assistant", |event| event.author.as_str());
        if let Some(output) = result.output {
            println!("{speaker}>");
            render(&output);
        }
        self.usage.add(
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
        );
        Ok(())
    }
}

fn render(text: &str) {
    if io::stdout().is_terminal() {
        termimad::MadSkin::default().print_text(text);
    } else {
        println!("{text}");
    }
}
