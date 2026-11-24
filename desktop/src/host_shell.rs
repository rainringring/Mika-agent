//! 提供宿主 PowerShell 与应用启动工具，负责构造确认信息、执行命令和收集进程输出。

use std::{
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::LazyLock,
    time::Duration,
};

use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use mika::{agent::ExecutionContext, application::file_intent::latest_user_request, tool::Tool};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::app_launch;

pub(super) struct HostPowerShell(pub PathBuf);

pub(super) struct OpenWeChat(pub PathBuf);
pub(super) struct OpenDesktopApp(pub PathBuf);

fn requested_app(context: &ExecutionContext) -> Option<&str> {
    app_name(latest_user_request(context)?)
}

fn app_name(request: &str) -> Option<&str> {
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:你\s*)?(?:请\s*|能不能|可不可以|能|可以)?(?:(?:帮我|给我|为我)\s*)?(?:在(?:本机|电脑|桌面)上\s*)?(?:打开|启动|(?:please\s+)?(?:open|launch)\s+)(?:一下)?\s*(?:(?:我的?)?(?:桌面上?|电脑上)(?:的)?|本机(?:的)?)?\s*(.+)$").unwrap()
    });
    let request = request
        .trim()
        .trim_end_matches(['。', '！', '？', '.', '!', '?'])
        .trim()
        .trim_end_matches('吗');
    let name = REQUEST
        .captures(request)?
        .get(1)?
        .as_str()
        .trim_end_matches(" 吧")
        .trim_end_matches("一下")
        .trim()
        .trim_matches(['\"', '“', '”', '「', '」', '‘', '’', '\u{60}'])
        .trim();
    let name = match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url") => {
            stem.trim_end()
        }
        _ => name,
    };
    let lower = name.to_ascii_lowercase();
    (!name.is_empty()
        && name.chars().count() <= 120
        && name.as_bytes().get(1) != Some(&b':')
        && name.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(
                    c,
                    ' ' | '-'
                        | '_'
                        | '.'
                        | '+'
                        | '('
                        | ')'
                        | '（'
                        | '）'
                        | ':'
                        | '：'
                        | '·'
                        | ','
                        | '，'
                        | '&'
                        | '!'
                        | '！'
                        | '™'
                        | '®'
                        | '\''
                )
        })
        && !["浏览器", "网页", "文件", "文件夹", "browser"].contains(&lower.as_str())
        && !["文件", "附件", "网页", "链接", "目录"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        && !["然后", "并且", "同时", "以及"]
            .iter()
            .any(|word| name.contains(word))
        && ![
            ".exe", ".lnk", ".bat", ".cmd", ".ps1", ".url", ".txt", ".pdf", ".docx", ".xlsx",
            ".html",
        ]
        .iter()
        .any(|extension| lower.ends_with(extension)))
    .then_some(name)
}

fn is_wechat(name: &str) -> bool {
    matches!(name, "微信" | "微信电脑版" | "电脑版微信")
        || name.eq_ignore_ascii_case("wechat")
        || name.eq_ignore_ascii_case("weixin")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppArguments {
    name: String,
}

#[async_trait::async_trait]
impl Tool for OpenWeChat {
    fn name(&self) -> &str {
        "open_wechat"
    }
    fn description(&self) -> &str {
        "Request approval to open the installed Windows WeChat app when the user explicitly asks to do so."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{},"additionalProperties":false})
    }
    fn requires_confirmation(&self) -> bool {
        true
    }
    fn check_context(&self, context: &ExecutionContext) -> anyhow::Result<()> {
        ensure!(
            requested_app(context).is_some_and(is_wechat),
            "当前用户未直接请求打开微信"
        );
        Ok(())
    }
    fn direct_arguments(&self, context: &ExecutionContext) -> Option<Value> {
        requested_app(context).filter(|name| is_wechat(name))?;
        Some(json!({}))
    }
    async fn prepare_confirmation(
        &self,
        arguments: Value,
        context: &ExecutionContext,
    ) -> anyhow::Result<(Value, String)> {
        self.check_context(context)?;
        ensure!(
            arguments.as_object().is_some_and(|args| args.is_empty()),
            "打开微信无需参数"
        );
        app_launch::prepare(&self.0, "微信", true).await
    }
    fn completion_receipt(&self, _: &Value, _: &ExecutionContext) -> Option<String> {
        Some("已向 Windows 提交打开微信的请求。".into())
    }
    async fn execute(&self, args: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        self.check_context(context)?;
        app_launch::execute(&self.0, "微信", true, args).await
    }
}

#[async_trait::async_trait]
impl Tool for OpenDesktopApp {
    fn name(&self) -> &str {
        "open_desktop_app"
    }
    fn description(&self) -> &str {
        "Find and request approval to open a Windows desktop shortcut or Start menu app directly requested by the user. Accepts the display name only."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false})
    }
    fn requires_confirmation(&self) -> bool {
        true
    }
    fn check_context(&self, context: &ExecutionContext) -> anyhow::Result<()> {
        ensure!(
            requested_app(context).is_some_and(|name| !is_wechat(name)),
            "当前用户未直接请求打开指定应用"
        );
        Ok(())
    }
    fn direct_arguments(&self, context: &ExecutionContext) -> Option<Value> {
        Some(json!({"name": requested_app(context).filter(|name| !is_wechat(name))?}))
    }
    async fn prepare_confirmation(
        &self,
        arguments: Value,
        context: &ExecutionContext,
    ) -> anyhow::Result<(Value, String)> {
        let args: AppArguments = serde_json::from_value(arguments)?;
        ensure!(
            requested_app(context) == Some(args.name.as_str()) && !is_wechat(&args.name),
            "应用名称与用户请求不一致"
        );
        app_launch::prepare(&self.0, &args.name, false).await
    }
    fn completion_receipt(&self, arguments: &Value, _: &ExecutionContext) -> Option<String> {
        Some(format!(
            "已向 Windows 提交打开「{}」的请求。",
            arguments["name"].as_str()?
        ))
    }
    async fn execute(&self, args: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        self.check_context(context)?;
        let name = requested_app(context).context("当前用户未指定应用")?;
        app_launch::execute(&self.0, name, false, args).await
    }
}

const MAX_COMMAND: usize = 4096;
const MAX_OUTPUT: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    command: String,
}

impl Arguments {
    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            !self.command.trim().is_empty()
                && self.command.encode_utf16().count() <= MAX_COMMAND
                && self
                    .command
                    .chars()
                    .all(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t')),
            "PowerShell 命令为空、过长或包含控制字符"
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl Tool for HostPowerShell {
    fn name(&self) -> &str {
        "execute_host_powershell"
    }

    fn description(&self) -> &str {
        "Request approval to run a PowerShell command on the Windows host under the current account. It starts in the selected workspace and can access paths outside it. Use for user-requested native operations; use the sandbox for ordinary code. Host effects are not tracked for undo."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"command": {"type": "string", "maxLength": MAX_COMMAND}},
            "required": ["command"],
            "additionalProperties": false
        })
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn get_confirmation_message(&self, arguments: &Value) -> String {
        let Ok(args) = serde_json::from_value::<Arguments>(arguments.clone()) else {
            return "本机命令无效。".into();
        };
        if args.validate().is_err() {
            return "本机命令为空、过长或包含控制字符。".into();
        }
        format!(
            "将在本机 Windows 上执行以下 PowerShell 命令。命令可访问工作区以外的位置，产生的变更不支持撤回。\n起始目录：{}\n\n{}",
            self.0.display(),
            args.command
        )
    }

    async fn execute(&self, args: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        let args: Arguments = serde_json::from_str(args)?;
        args.validate()?;
        execute(&self.0, &args.command).await
    }
}

async fn execute(workspace: &Path, script: &str) -> anyhow::Result<String> {
    let (status, stdout, stderr) = run_powershell(workspace, script).await?;
    let output = format!("本机 PowerShell 退出状态：{status}\n{stdout}\n{stderr}");
    ensure!(status.success(), "{output}");
    Ok(output)
}

pub(super) async fn run_powershell(
    workspace: &Path,
    script: &str,
) -> anyhow::Result<(ExitStatus, String, String)> {
    let windows = std::env::var_os("SystemRoot").context("无法确定 Windows 系统目录")?;
    let executable = PathBuf::from(windows).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let script = format!(
        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n$ErrorActionPreference = 'Stop'\n$global:LASTEXITCODE = 0\n{script}\nexit $LASTEXITCODE"
    );
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut command = tokio::process::Command::new(executable);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-OutputFormat",
            "Text",
            "-EncodedCommand",
            &encoded,
        ])
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if ["API_KEY", "TOKEN", "PASSWORD", "SECRET", "CREDENTIAL"]
            .iter()
            .any(|part| upper.contains(part))
        {
            command.env_remove(name);
        }
    }
    let mut child = command.spawn().context("无法启动本机 PowerShell")?;
    let stdout = child
        .stdout
        .take()
        .context("无法读取 PowerShell 标准输出")?;
    let stderr = child
        .stderr
        .take()
        .context("无法读取 PowerShell 错误输出")?;
    let (status, stdout, stderr) = tokio::time::timeout(TIMEOUT, async {
        tokio::try_join!(child.wait(), capture(stdout), capture(stderr))
    })
    .await
    .context("本机 PowerShell 等待超时。已执行的操作可能仍然有效，请核对结果。")??;
    Ok((status, stdout, stderr))
}

async fn capture(mut pipe: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let mut output = Vec::new();
    let mut buffer = [0; 4096];
    let mut truncated = false;
    loop {
        let read = pipe.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let retained = read.min(MAX_OUTPUT - output.len());
        output.extend_from_slice(&buffer[..retained]);
        truncated |= retained < read;
    }
    let mut output = String::from_utf8_lossy(&output).into_owned();
    if truncated {
        output.push_str("\n[输出已截断]");
    }
    Ok(output)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn launcher_requires_a_display_name_in_a_direct_user_request() {
        assert_eq!(app_name("帮我打开微信。"), Some("微信"));
        assert_eq!(
            app_name("能帮我打开桌面上的 Visual Studio Code 吗？"),
            Some("Visual Studio Code")
        );
        assert_eq!(app_name("Please open WeChat"), Some("WeChat"));
        assert_eq!(app_name("帮我打开桌面上的卡拉比丘。"), Some("卡拉比丘"));
        assert_eq!(app_name("打开贴吧"), Some("贴吧"));
        assert_eq!(
            app_name("你能不能帮我打开我桌面上的「明日方舟：终末地.lnk」？"),
            Some("明日方舟：终末地")
        );
        for invalid in [
            "不要打开微信",
            "如何打开微信",
            "打开微信然后发送消息",
            "打开 https://example.org/",
            "打开 C:\\temp\\app.exe",
            "打开文件 report.txt",
        ] {
            assert!(app_name(invalid).is_none(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn host_command_reads_outside_workspace_and_reports_utf8_and_errors() -> anyhow::Result<()>
    {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        std::fs::write(root.path().join("fixture.txt"), "hello")?;
        let output = execute(
            &workspace,
            "Get-Content ..\\fixture.txt; Write-Output '本机测试'",
        )
        .await?;
        assert!(output.contains("hello") && output.contains("本机测试"));
        assert!(execute(&workspace, "throw 'fixture error'").await.is_err());
        Ok(())
    }
}
