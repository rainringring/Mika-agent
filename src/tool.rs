use std::{collections::HashMap, sync::Arc};

use anyhow::Ok;
use async_openai::types::chat::ChatCompletionTools;

use crate::{tool::{failing_tools::AlwaysFailingWikipediaTool, reflection::ReflectionTool}, tools::{
    calculator::{definition::calculator_tool_definition, r#impl::CalculatorTool}, file_delete::r#impl::DeleteFileTool, file_list::r#impl::ListFileTool, file_read::r#impl::ReadFileTool, file_unzip::r#impl::UnzipFileTool, mcp::{client::McpClient, tool::McpTool}, planning::CreateTasksTool, read_image::r#impl::ReadImageTool, tool::Tool, web_search::{definition::web_search_tool_definition, r#impl::WebSearchTool},
}};

pub mod calculator;
pub mod file_delete;
pub mod file_list;
pub mod file_read;
pub mod file_unzip;
pub mod mcp;
pub mod memory_tool;
pub mod planning;
pub mod read_image;
pub mod tool;
pub mod web_search;
pub mod reflection;
pub mod failing_tools;
pub mod code;

pub type ToolBox = HashMap<String, Box<dyn Tool>>;

pub async fn build_tool_box() -> anyhow::Result<ToolBox> {
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(CalculatorTool),
        Box::new(WebSearchTool),
        Box::new(CreateTasksTool),
        Box::new(ReflectionTool),
        Box::new(AlwaysFailingWikipediaTool),
    ];

    let mcp_client = Arc::new(McpClient::connect().await?);
    for tool in mcp_client.list_tools().await? {
        tools.push(Box::new(McpTool::new(mcp_client.clone(), tool)));
    }

    Ok(into_toolbox(tools))
}

pub fn build_file_explorer_toolbox(vision_model: impl Into<String>) -> ToolBox {
    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(ReadFileTool),
        Box::new(ListFileTool),
        Box::new(DeleteFileTool),
        Box::new(UnzipFileTool),
        Box::new(ReadImageTool::new(vision_model)),
    ];
    into_toolbox(tools)
}

fn into_toolbox(tools: Vec<Box<dyn Tool>>) -> ToolBox {
    tools
        .into_iter()
        .map(|t| (t.name().to_string(), t))
        .collect()
}
