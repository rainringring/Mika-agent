//! 按服务名选择 MCP 服务实现，并在标准输入输出传输上提供它。

mod expense;
mod wikipedia;

pub const NAMES: [&str; 2] = ["expense_mcp_server", "wikipedia_mcp_server"];

pub async fn serve(name: &str) -> anyhow::Result<()> {
    match name {
        "expense_mcp_server" => expense::serve().await,
        "wikipedia_mcp_server" => wikipedia::serve().await,
        _ => anyhow::bail!("unknown MCP server: {name}"),
    }
}
