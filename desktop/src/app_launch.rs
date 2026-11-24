//! 把用户请求的应用名解析为启动目标，并在实际启动前重新核对审批时记录的目标。

use std::path::Path;

use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::host_shell::run_powershell;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    name: String,
    fingerprint: String,
}

#[derive(Deserialize)]
struct LaunchTarget {
    label: String,
    source: String,
    target: String,
    arguments: String,
    directory: String,
    fingerprint: String,
}

pub(super) async fn prepare(
    workspace: &Path,
    name: &str,
    wechat: bool,
) -> anyhow::Result<(Value, String)> {
    let resolution = run(workspace, name, wechat, None).await?;
    let target: LaunchTarget =
        serde_json::from_str(&resolution).context("无法读取 Windows 启动项")?;
    let mut message = format!(
        "启动「{}」？\n来源：{}\n目标：{}",
        target.label, target.source, target.target
    );
    if !target.arguments.is_empty() {
        message.push_str(&format!("\n快捷方式自带参数：{}", target.arguments));
    }
    if !target.directory.is_empty() {
        message.push_str(&format!("\n启动目录：{}", target.directory));
    }
    message.push_str("\n\n此审批仅允许启动上述目标。应用启动不在工作区文件撤回范围内。");
    Ok((
        serde_json::to_value(Approval {
            name: name.into(),
            fingerprint: target.fingerprint,
        })?,
        message,
    ))
}

pub(super) async fn execute(
    workspace: &Path,
    name: &str,
    wechat: bool,
    arguments: &str,
) -> anyhow::Result<String> {
    let approval: Approval = serde_json::from_str(arguments)
        .context("启动审批缺少目标信息，请重新发送打开应用的请求")?;
    ensure!(approval.name == name, "应用名称与审批不一致");
    run(workspace, name, wechat, Some(&approval.fingerprint)).await
}

async fn run(
    workspace: &Path,
    name: &str,
    wechat: bool,
    expected: Option<&str>,
) -> anyhow::Result<String> {
    let request = STANDARD.encode(serde_json::to_vec(&json!({
        "name": name, "wechat": wechat, "expected": expected,
    }))?);
    let operation = include_str!("app_launch.ps1");
    let script = format!(
        "$request = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{request}')) | ConvertFrom-Json\n{operation}"
    );
    let (status, stdout, stderr) = run_powershell(workspace, &script).await?;
    ensure!(
        status.success(),
        "{}",
        if stdout.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        }
    );
    Ok(stdout)
}
