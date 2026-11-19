#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    ai_agent::tool::mcp::server::serve("expense_mcp_server").await
}
