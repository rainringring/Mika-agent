#[tokio::main]
async fn main() -> anyhow::Result<()> {
    ai_agent::tool::mcp::server::serve("wikipedia_mcp_server").await
}
