#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    mika::tool::mcp::server::serve("expense_mcp_server").await
}
