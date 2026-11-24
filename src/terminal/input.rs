//! 处理终端输入合并、输入文本整理和交互式确认。

use std::io::{self, BufRead, IsTerminal, Write};

use crate::agent::confirmation::{PendingToolCall, ToolConfirmation};

pub(super) fn read_input() -> io::Result<Option<String>> {
    let interactive = io::stdout().is_terminal();
    let mut stdin = io::stdin().lock();
    let mut buffer = String::new();
    loop {
        if interactive {
            print!("{}", if buffer.is_empty() { "你> " } else { "...> " });
            io::stdout().flush()?;
        }
        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            return Ok((!buffer.is_empty()).then_some(buffer));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(prefix) = line.strip_suffix('\\') {
            buffer.push_str(prefix);
            buffer.push('\n');
        } else {
            buffer.push_str(line);
            return Ok(Some(buffer));
        }
    }
}

pub(super) fn confirm(pending: &[PendingToolCall]) -> io::Result<Vec<ToolConfirmation>> {
    let mut approve_all = false;
    pending
        .iter()
        .map(|call| {
            let approved = if approve_all {
                true
            } else {
                println!("{}", call.confirmation_message);
                print!("是否批准？[y/N/a 全部批准] ");
                io::stdout().flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                match answer.trim().to_ascii_lowercase().as_str() {
                    "y" | "yes" => true,
                    "a" | "all" => {
                        approve_all = true;
                        true
                    }
                    _ => false,
                }
            };
            Ok(ToolConfirmation {
                tool_call_id: call.tool_call.tool_call_id.clone(),
                approved,
                reason: (!approved).then(|| "用户拒绝了这次操作".into()),
                modified_arguments: None,
            })
        })
        .collect()
}
