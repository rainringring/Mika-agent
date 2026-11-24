//! 费用示例 MCP 服务的独立入口，读取环境配置并启动标准输入输出服务。

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    mika::tool::mcp::server::serve("expense_mcp_server").await
}
