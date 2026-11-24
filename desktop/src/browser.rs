//! 将模型工具和消息链接接到系统默认浏览器，集中处理网址检查与 Windows 打开操作。

use std::ffi::OsStr;

use anyhow::{Context, ensure};
use mika::{agent::ExecutionContext, tool::Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

pub(super) struct OpenBrowser;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserArgs {
    url: Option<String>,
}

fn target(args: &BrowserArgs) -> anyhow::Result<String> {
    let Some(raw) = args.url.as_deref() else {
        return Ok("https://example.com/".into());
    };
    ensure!(
        raw.len() <= 2048 && !raw.chars().any(char::is_control),
        "浏览器地址无效"
    );
    let parsed = Url::parse(raw).context("请输入完整的 HTTPS 网页地址")?;
    ensure!(
        parsed.scheme() == "https" && parsed.host_str().is_some(),
        "只允许打开 HTTPS 网页"
    );
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "网址不能包含账号或密码"
    );
    match parsed.host() {
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.');
            ensure!(
                domain.contains('.')
                    && ![
                        "localhost",
                        "local",
                        "internal",
                        "test",
                        "invalid",
                        "example",
                        "onion"
                    ]
                    .iter()
                    .any(|suffix| domain == *suffix || domain.ends_with(&format!(".{suffix}"))),
                "请选择公开域名"
            );
        }
        _ => anyhow::bail!("不允许直接打开 IP 地址"),
    }
    ensure!(parsed.port().is_none(), "仅允许 HTTPS 默认端口");
    Ok(parsed.to_string())
}

#[async_trait::async_trait]
impl Tool for OpenBrowser {
    fn name(&self) -> &str {
        "open_browser"
    }

    fn description(&self) -> &str {
        "When the user asks to open a browser or a public HTTPS page on Windows, request approval for this visible desktop action. If no address is requested, omit url to open the example.com start page. This does not fetch page contents."
    }

    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"url":{"type":"string","description":"Public HTTPS address requested by the user. Omit to open example.com."}},"additionalProperties":false})
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn get_confirmation_message(&self, arguments: &Value) -> String {
        let destination = serde_json::from_value(arguments.clone())
            .ok()
            .and_then(|args| target(&args).ok());
        match destination {
            Some(url) => format!("将在 Windows 默认浏览器打开：{url}"),
            None => "浏览器地址不符合要求，系统不会打开。".into(),
        }
    }

    async fn execute(&self, arguments: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        let address = target(&serde_json::from_str(arguments)?)?;
        tokio::task::spawn_blocking(move || {
            shell_open(OsStr::new(&address))?;
            Ok(format!("已向 Windows 默认浏览器提交打开请求：{address}"))
        })
        .await?
    }
}

#[tauri::command]
pub async fn open_message_link(url: String) -> Result<(), String> {
    let address = target(&BrowserArgs { url: Some(url) }).map_err(|error| error.to_string())?;
    tokio::task::spawn_blocking(move || shell_open(OsStr::new(&address)))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
pub(super) fn shell_open(path: &OsStr) -> anyhow::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let operation: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let target: Vec<u16> = path.encode_wide().chain([0]).collect();
    let status = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    ensure!(status > 32, "Windows 未能打开链接（错误 {status}）");
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn shell_open(_: &OsStr) -> anyhow::Result<()> {
    anyhow::bail!("仅 Windows 桌面版支持打开本机链接")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_local_files_credentials_and_non_browser_protocols() {
        for url in [
            "file:///C:/Windows",
            "javascript:alert(1)",
            "https://127.0.0.1",
            "https://localhost",
            "https://user:secret@example.com",
            "https://example.com:444",
        ] {
            assert!(
                target(&BrowserArgs {
                    url: Some(url.into())
                })
                .is_err(),
                "{url}"
            );
        }
        assert_eq!(
            target(&BrowserArgs {
                url: Some("https://www.rust-lang.org".into())
            })
            .unwrap(),
            "https://www.rust-lang.org/"
        );
    }
}
