//! 维基百科 MCP 服务的独立入口，向 MCP 客户端提供查询能力。

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    mika::tool::mcp::server::serve("wikipedia_mcp_server").await
}
