//! 登记工具模块，定义按名称查询的工具集合，并组装运行时可用的默认工具。

use std::{collections::HashMap, sync::Arc};

use self::{
    calculator::r#impl::CalculatorTool,
    file::{
        delete::r#impl::DeleteFileTool, image::r#impl::ReadImageTool, list::r#impl::ListFileTool,
        read::r#impl::ReadFileTool, unzip::r#impl::UnzipFileTool,
    },
    mcp::{client::McpClient, tool::McpTool},
    planning::CreateTasksTool,
    reflection::ReflectionTool,
    web_search::r#impl::WebSearchTool,
};

pub mod agent_tool;
pub mod calculator;
pub mod code;
pub mod contract;
pub mod file;
pub mod final_answer;
pub mod github_stars;
pub mod mcp;
pub mod memory_tool;
pub mod planning;
pub mod reflection;
pub(crate) mod skill;
pub mod web_search;

pub use contract as tool;
pub use contract::Tool;
pub use file::{
    audio, delete as file_delete, image as read_image, list as file_list, media as read_media,
    read as file_read, unzip as file_unzip,
};

pub type ToolBox = HashMap<String, Box<dyn Tool>>;

pub(crate) fn build_basic_toolbox() -> ToolBox {
    into_toolbox(vec![
        Box::new(github_stars::GithubStarsTool),
        Box::new(CalculatorTool),
        Box::new(WebSearchTool),
        Box::new(CreateTasksTool),
        Box::new(ReflectionTool),
    ])
}

pub(crate) async fn register_mcp_tools(toolbox: &mut ToolBox, server: &str) -> anyhow::Result<()> {
    insert_mcp_tools(toolbox, McpClient::connect_named(server).await?, false).await
}

pub(crate) async fn insert_mcp_tools(
    toolbox: &mut ToolBox,
    client: McpClient,
    confirm_writes: bool,
) -> anyhow::Result<()> {
    let client = Arc::new(client);
    for definition in client.list_tools().await? {
        let tool = McpTool::new(client.clone(), definition).with_write_confirmation(confirm_writes);
        toolbox.insert(tool.name().to_owned(), Box::new(tool));
    }
    Ok(())
}

pub async fn build_tool_box() -> anyhow::Result<ToolBox> {
    let mut toolbox = build_basic_toolbox();
    for server in ["expense_mcp_server", "wikipedia_mcp_server"] {
        register_mcp_tools(&mut toolbox, server).await?;
    }
    Ok(toolbox)
}

pub fn build_file_explorer_toolbox(vision_model: impl Into<String>) -> ToolBox {
    let audio_model = std::env::var("AUDIO_MODEL")
        .ok()
        .filter(|model| !model.trim().is_empty());
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(ReadFileTool),
        Box::new(ListFileTool),
        Box::new(DeleteFileTool),
        Box::new(UnzipFileTool),
        Box::new(ReadImageTool::new(vision_model)),
        Box::new(read_media::ReadMediaTool {
            audio_model: audio_model.clone(),
        }),
    ];
    if let Some(model) = audio_model {
        tools.push(Box::new(audio::ReadAudioTool { model }));
    }
    into_toolbox(tools)
}

fn into_toolbox(tools: Vec<Box<dyn Tool>>) -> ToolBox {
    tools
        .into_iter()
        .map(|t| (t.name().to_string(), t))
        .collect()
}
