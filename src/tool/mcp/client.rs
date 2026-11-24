//! 管理到 MCP 子进程的连接，列出服务工具并转发工具调用。

use anyhow::Result;
use rmcp::model::{CallToolRequestParams, Tool};
use rmcp::service::{RoleClient, RunningService};
use rmcp::{ServiceExt, transport::TokioChildProcess};
use tokio::process::Command;

/// 对一个 MCP Server 连接的封装。内部启动了一个子进程
/// （expense_mcp_server），通过 stdio 跟它通信。
pub struct McpClient {
    service: RunningService<RoleClient, ()>,
}

impl McpClient {
    /// 把 expense_mcp_server 当子进程拉起来，并建立连接
    pub async fn connect() -> Result<Self> {
        Self::connect_named("expense_mcp_server").await
    }

    pub async fn connect_named(name: &str) -> Result<Self> {
        if !super::server::NAMES.contains(&name) {
            anyhow::bail!("unknown MCP server: {name}");
        }
        let executable = std::env::current_exe()?.with_file_name(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        });
        let command = if executable.is_file() {
            Command::new(executable)
        } else {
            let mut command = Command::new("cargo");
            command.args(["run", "--quiet", "--bin", name]);
            command
        };
        Self::connect_process(command).await
    }

    pub(crate) async fn connect_embedded(name: &str) -> Result<Self> {
        if !super::server::NAMES.contains(&name) {
            anyhow::bail!("unknown MCP server: {name}");
        }
        let mut command = Command::new(std::env::current_exe()?);
        command.args(["--mcp-server", name]);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        Self::connect_process(command).await
    }

    // MCP 客户端通过子进程的标准输入输出交换消息，rmcp 在连接时完成协议初始化。
    async fn connect_process(command: Command) -> Result<Self> {
        let service = ().serve(TokioChildProcess::new(command)?).await?;
        Ok(Self { service })
    }

    /// 拿到 server 暴露的所有工具
    pub async fn list_tools(&self) -> Result<Vec<Tool>> {
        let result = self.service.list_tools(Default::default()).await?;
        Ok(result.tools)
    }

    /// 按名字调用某个工具，arguments 是一个 JSON 对象
    pub async fn call_tool(&self, name: &str, arguments: serde_json::Value) -> Result<String> {
        let params = CallToolRequestParams::new(name.to_string())
            .with_arguments(arguments.as_object().cloned().unwrap_or_default());

        let result = self.service.call_tool(params).await?;

        let text = result
            .content
            .iter()
            .filter_map(|block| block.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");

        if result.is_error.unwrap_or(false) {
            anyhow::bail!("MCP tool {name} failed: {text}");
        }

        Ok(text)
    }
}
