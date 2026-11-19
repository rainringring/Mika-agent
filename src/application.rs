use std::{path::Path, sync::Arc, time::Duration};

use chrono::Local;
use serde::{Deserialize, Serialize};

mod workspace;
pub use workspace::{Workspace, WriteFileTool};

use crate::{
    agent::{
        callback::{
            context_optimizer::ContextOptimizer, memory_injection::MemoryInjectionCallback,
            search_compressor::SearchCompressorCallback,
        },
        runtime::Agent,
    },
    constant::DEEPSEEK_FLASH_4_1,
    memory::{callback::SaveMemoryCallback, memory_manager::TaskMemoryManager},
    multi_agent::{
        runner::WorkflowRunner,
        tree::{AgentTree, AgentTreeNode},
    },
    sandbox::config::CodeExecutionSettings,
    tool::{
        ToolBox, build_basic_toolbox, build_file_explorer_toolbox,
        code::{register_code_tools, register_configured_code_tools},
        file_list::r#impl::ListFileTool,
        file_read::r#impl::ReadFileTool,
        insert_mcp_tools,
        mcp::{client::McpClient, server},
        memory_tool::RecallMemoryTool,
        register_mcp_tools,
        skill::SkillLibrary,
    },
};

pub struct Team {
    pub model: String,
    pub tree: Arc<AgentTree>,
    pub runner: WorkflowRunner,
    pub members: Vec<Member>,
    pub memory: Option<Arc<TaskMemoryManager>>,
    pub mcp: Vec<&'static str>,
    pub code: bool,
    pub skills: usize,
    pub unavailable: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopFeatures {
    pub code: bool,
    pub skills: bool,
    pub memory: bool,
    pub audio: bool,
}

impl Default for DesktopFeatures {
    fn default() -> Self {
        Self {
            code: true,
            skills: true,
            memory: true,
            audio: false,
        }
    }
}

pub struct DesktopProfile<'a> {
    pub private_directory: &'a Path,
    pub session_id: &'a str,
    pub skills_directory: &'a Path,
    pub features: DesktopFeatures,
}

#[derive(Clone, Serialize)]
pub struct Member {
    pub name: &'static str,
    pub description: &'static str,
    pub tools: Vec<String>,
}

impl Team {
    pub async fn build() -> anyhow::Result<Self> {
        Self::assemble(None, None).await
    }

    pub async fn for_desktop(
        workspace: Workspace,
        profile: DesktopProfile<'_>,
    ) -> anyhow::Result<Self> {
        Self::assemble(Some(workspace), Some(profile)).await
    }

    async fn assemble(
        workspace: Option<Workspace>,
        profile: Option<DesktopProfile<'_>>,
    ) -> anyhow::Result<Self> {
        let mut unavailable = Vec::new();
        let model = std::env::var("AGENT_MODEL").unwrap_or_else(|_| DEEPSEEK_FLASH_4_1.into());
        let memory = match configured_memory(&model, profile.as_ref()) {
            Ok(memory) => memory,
            Err(error) => {
                eprintln!("长期记忆不可用：{error:#}");
                unavailable.push("长期记忆".into());
                None
            }
        };

        let mut root_tools = build_basic_toolbox();
        let mut mcp = Vec::new();
        for server in server::NAMES {
            let connected = if workspace.is_some() {
                tokio::time::timeout(Duration::from_secs(8), async {
                    let client = McpClient::connect_embedded(server).await?;
                    insert_mcp_tools(&mut root_tools, client, true).await
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
            } else {
                register_mcp_tools(&mut root_tools, server).await
            };
            match connected {
                Ok(()) => mcp.push(server),
                Err(error) => {
                    eprintln!("{server} 不可用：{error:#}");
                    unavailable.push(server.into());
                }
            }
        }
        let mut file_tools = build_file_explorer_toolbox(&model);
        file_tools.remove("read_image");
        if profile
            .as_ref()
            .is_some_and(|profile| !profile.features.audio)
        {
            file_tools.remove("read_audio");
        }
        if let Some(workspace) = &workspace {
            file_tools.insert(
                "read_media".into(),
                Box::new(crate::tool::read_media::ReadMediaTool { audio_model: None }),
            );
            workspace.scope_file_tools(&mut file_tools);
            file_tools.insert(
                "write_file".into(),
                Box::new(WriteFileTool::new(workspace.clone())),
            );
        }
        root_tools.extend(file_tools);

        let mut math_tools = take_tools(&mut root_tools, &["calculator"]);
        let mut research_tools = take_tools(
            &mut root_tools,
            &["web_search", "github_stars", "wiki_summary"],
        );
        let mut coder_tools = ToolBox::from([
            (
                "read_file".into(),
                Box::new(ReadFileTool) as Box<dyn crate::tool::tool::Tool>,
            ),
            (
                "list_files".into(),
                Box::new(ListFileTool) as Box<dyn crate::tool::tool::Tool>,
            ),
        ]);
        if let Some(workspace) = &workspace {
            workspace.scope_file_tools(&mut coder_tools);
            coder_tools.insert(
                "write_file".into(),
                Box::new(WriteFileTool::new(workspace.clone())),
            );
        }
        let skill_library = profile
            .as_ref()
            .filter(|p| p.features.skills)
            .and_then(|p| match SkillLibrary::open(p.skills_directory) {
                Ok(library) => Some(library),
                Err(_) if !p.skills_directory.exists() => None,
                Err(error) => {
                    eprintln!("技能目录不可用：{error:#}");
                    unavailable.push("技能".into());
                    None
                }
            });
        let desktop_skills = skill_library.as_ref().map_or(0, SkillLibrary::len);
        let sandbox = match &profile {
            Some(p) if p.features.code => {
                register_configured_code_tools(
                    &mut coder_tools,
                    CodeExecutionSettings {
                        workspace: p.private_directory.join("sandbox").join(p.session_id),
                        upload_root: workspace.as_ref().map(|scope| scope.root().to_owned()),
                        skills_dir: (desktop_skills > 0).then(|| p.skills_directory.to_owned()),
                    },
                    Some(Duration::from_secs(8 * 3600)),
                )
                .await
            }
            Some(_) => Ok(String::new()),
            None => register_code_tools(&mut coder_tools).await,
        };
        let sandbox_prompt = match sandbox {
            Ok(prompt) => prompt,
            Err(error) => {
                eprintln!("代码沙箱不可用：{error:#}");
                unavailable.push("代码沙箱".into());
                String::new()
            }
        };
        let code = coder_tools.contains_key("execute_python");
        if let Some(workspace) = &workspace {
            workspace.scope_upload_tool(&mut coder_tools);
        }
        let skills = if profile.is_some() {
            desktop_skills
        } else {
            usize::from(sandbox_prompt.contains("Available Skills"))
        };
        let skill_library = skill_library
            .filter(|library| library.len() > 0)
            .map(Arc::new);
        let skill_prompt = skill_library
            .as_ref()
            .map_or_else(String::new, |library| library.prompt(code));
        let mut writing_tools = ToolBox::new();
        if let Some(memory) = &memory {
            for toolbox in [
                &mut root_tools,
                &mut research_tools,
                &mut math_tools,
                &mut coder_tools,
                &mut writing_tools,
            ] {
                toolbox.insert(
                    "recall_memory".into(),
                    Box::new(RecallMemoryTool::new(memory.clone())),
                );
            }
        }
        let mut members = Vec::new();
        let mut member = |name, description, instructions: String, mut tools: ToolBox, steps| {
            if let Some(library) = &skill_library {
                tools.insert("load_skill".into(), Box::new(library.clone()));
            }
            let mut tool_names: Vec<_> = tools.keys().cloned().collect();
            tool_names.sort();
            members.push(Member {
                name,
                description,
                tools: tool_names,
            });
            let mut agent = Agent::new(
                &model,
                Some(format!("{instructions}{skill_prompt}")),
                Arc::new(tools),
            )
            .with_max_steps(steps)
            .with_before_llm_callback(Arc::new(ContextOptimizer::new(&model)))
            .with_after_tool_callback(Arc::new(SearchCompressorCallback::from_env()));
            if matches!(name, "assistant" | "coder") && workspace.is_some() {
                agent = agent.with_max_output_tokens(8192);
            }
            if let Some(memory) = &memory {
                agent = agent
                    .with_before_llm_callback(Arc::new(MemoryInjectionCallback::new(
                        memory.clone(),
                    )))
                    .with_after_run_callback(Arc::new(SaveMemoryCallback(memory.clone())));
            }
            AgentTreeNode::new(name, description, agent)
        };

        let now = Local::now().format("%Y-%m-%d %H:%M:%S");
        let workspace_prompt = if workspace.is_some() {
            "\n文件工具以用户选定的工作区为根目录。列出根目录时使用 .，其他文件操作使用相对路径。read_file 可以解析文本、CSV、DOCX、Excel、ZIP 目录和 PDF 文本层；扫描 PDF 和图片不能当作已识别文本。需要运行代码分析文件时，转交 coder；coder 先用 upload_file 将工作区相对路径对应的文件复制到沙箱，再执行 Python 或 Bash。上传与执行各自需要审批。不要假定沙箱能直接读取 Windows 工作区。"
        } else {
            ""
        };
        let deliverable_prompt = if workspace.is_some() {
            "\n用户要求制作可用的应用、网页或文件时，交付物是工作区里的实际文件，即使用户没说「保存」或没给文件名。网页和项目转交 coder；简单文本文件可以直接调用 write_file。用户只要求讲解或在聊天里展示示例时，直接回答。只有工具成功写入后才说已交付，并给出相对路径。"
        } else {
            ""
        };
        let write_prompt = if workspace.is_some() {
            "\n使用 write_file 将完整产物交付到用户工作区；不要只在对话里贴代码。没有指定路径时选择合适的相对文件名，简单网页优先做成可直接打开的单个 index.html，包含必要的 HTML、CSS 和 JavaScript。创建文件不需要 Podman。写入须审批，成功后仅使用 read_file 或 list_files 核对，不能用 Bash 或 Python 查询用户工作区。最终说明实际写入的相对路径和使用方式。如果写入被拒绝，或 Windows 拒绝访问工作区，说明文件未生成和原因，不要换个名字反复请求审批。"
        } else {
            ""
        };
        let root = member(
            "assistant",
            "通用助手，负责文件、费用和任务分派",
            format!(
                "你是工作区助手，用中文和 Markdown 回答。当前本地时间为 {now}。\n\
                将需要联网检索或 GitHub 数据的任务转交给 researcher，精确计算转交给 math，\
                代码和沙箱任务转交给 coder，写作与改写转交给 writing。\
                文件、费用、规划和反思可以直接使用工具。不要编造工具结果。{workspace_prompt}{deliverable_prompt}"
            ),
            root_tools,
            24,
        );
        let researcher = member(
            "researcher",
            "联网检索、Wikipedia 与 GitHub 数据专家",
            "使用 web_search、wiki_summary 和 github_stars 查证信息。给出可核实的来源。".into(),
            research_tools,
            12,
        );
        let math = member(
            "math",
            "数学计算专家",
            "使用 calculator 精确计算，并给出明确答案。其他任务交给合适的专家。".into(),
            math_tools,
            6,
        );
        let coder = member(
            "coder",
            "应用和代码产物、文件写入、沙箱与技能专家",
            format!(
                "处理代码任务。仅使用实际可用的工具。遇到执行错误先分析。不要编造运行结果。{workspace_prompt}{write_prompt}\n{sandbox_prompt}"
            ),
            coder_tools,
            12,
        );
        let writing = member(
            "writing",
            "写作与改写专家",
            "根据用户的用途、口吻和篇幅要求完成写作或改写。".into(),
            writing_tools,
            8,
        );
        let tree = Arc::new(
            root.with_children(vec![researcher, math, coder, writing])
                .build(8)?,
        );
        let runner = WorkflowRunner::new(tree.clone());
        Ok(Self {
            model,
            tree,
            runner,
            members,
            memory,
            mcp,
            code,
            skills,
            unavailable,
        })
    }
}

fn take_tools(source: &mut ToolBox, names: &[&str]) -> ToolBox {
    names
        .iter()
        .filter_map(|&name| Some((name.to_owned(), source.remove(name)?)))
        .collect()
}

fn configured_memory(
    model: &str,
    profile: Option<&DesktopProfile<'_>>,
) -> anyhow::Result<Option<Arc<TaskMemoryManager>>> {
    let enabled = profile.map_or_else(
        || std::env::var("AGENT_MEMORY").is_ok_and(|value| value == "1"),
        |p| p.features.memory,
    );
    if !enabled {
        return Ok(None);
    }
    let embedding = std::env::var("EMBEDDING_MODEL").unwrap_or_else(|_| "local".into());
    let default_path = if embedding == "local" {
        "agent-memory-local.sqlite"
    } else {
        "agent-memory.sqlite"
    };
    let database = if let Some(profile) = profile {
        std::fs::create_dir_all(profile.private_directory)?;
        profile
            .private_directory
            .join(default_path)
            .display()
            .to_string()
    } else {
        std::env::var("AGENT_MEMORY_DB").unwrap_or_else(|_| default_path.into())
    };
    Ok(Some(Arc::new(TaskMemoryManager::new(
        &database, model, embedding,
    )?)))
}
