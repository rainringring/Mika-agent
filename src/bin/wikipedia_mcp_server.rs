#[tokio::main]
async fn main() -> anyhow::Result<()> {
    mika::tool::mcp::server::serve("wikipedia_mcp_server").await
}
