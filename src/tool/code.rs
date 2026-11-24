//! 把沙箱执行器组装成 Python、Bash 和文件传入工具，并按运行方式配置工作区。

use std::{sync::Arc, time::Duration};

use crate::{
    sandbox::{
        CodeExecutor,
        bridge::{SandboxTool, sandbox_tools_prompt},
        config::{CodeExecutionSettings, settings_from},
        podman::{PodmanConfig, PodmanSandbox},
    },
    skill::{discover_skills, generate_skills_prompt},
    tool::{
        ToolBox,
        code::{
            bash::BashTool, execute_python::ExecutePythonTool, upload::UploadFileTool,
            wikipedia::WikipediaRevisions,
        },
        tool::Tool,
    },
};

pub mod bash;
mod desktop_executor;
pub mod execute_python;
pub mod upload;
pub mod wikipedia;

pub fn sandbox_tool_set() -> Vec<Arc<dyn SandboxTool>> {
    vec![Arc::new(WikipediaRevisions::new())]
}

pub async fn register_code_tools(toolbox: &mut ToolBox) -> anyhow::Result<String> {
    let Some(settings) = settings_from(|k| std::env::var(k).ok()).map_err(anyhow::Error::msg)?
    else {
        return Ok(String::new());
    };
    let skills = settings
        .skills_dir
        .as_deref()
        .map(discover_skills)
        .unwrap_or_default();
    let skills_prompt = generate_skills_prompt(&skills, "/skills");
    let mut prompt = register_configured_code_tools(toolbox, settings, None, None, false).await?;
    if !skills_prompt.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&skills_prompt);
    }
    Ok(prompt)
}

pub(crate) async fn register_configured_code_tools(
    toolbox: &mut ToolBox,
    settings: CodeExecutionSettings,
    lifetime: Option<Duration>,
    output_workspace: Option<crate::application::Workspace>,
    temporary: bool,
) -> anyhow::Result<String> {
    let CodeExecutionSettings {
        workspace,
        upload_root,
        skills_dir,
    } = settings;
    let tools = sandbox_tool_set();
    let mut cfg = PodmanConfig::new(workspace);
    cfg.skills_dir = skills_dir;
    if let Some(lifetime) = lifetime {
        cfg.lifetime = lifetime;
    }
    let sandbox: Arc<dyn CodeExecutor> = if output_workspace.is_some() {
        Arc::new(desktop_executor::DesktopExecutor::new(
            cfg,
            tools.clone(),
            temporary,
        ))
    } else {
        Arc::new(PodmanSandbox::start_with_tools(cfg, tools.clone()).await?)
    };

    let python = ExecutePythonTool::new(sandbox.clone());
    toolbox.insert(python.name().to_owned(), Box::new(python));

    let bash = BashTool::new(sandbox.clone());
    toolbox.insert(bash.name().to_owned(), Box::new(bash));
    if let Some(workspace) = output_workspace {
        let export = crate::application::workspace_export(workspace, sandbox.clone());
        toolbox.insert(export.name().to_owned(), export);
    }

    if let Some(root) = upload_root {
        let upload =
            UploadFileTool::new(sandbox.clone(), upload::UploadPolicy { allowed_root: root });
        toolbox.insert(upload.name().to_owned(), Box::new(upload));
    }
    Ok(sandbox_tools_prompt(&tools))
}
