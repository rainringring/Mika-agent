//! 多 Agent 示例程序的入口，按所选示例组装并运行不同的协作工作流。

use mika::{
    agent::{context::ExecutionContext, runtime::Agent},
    constant::DEEPSEEK_FLASH_4_1,
    multi_agent::{
        AgentNode, LoopWorkflow, NamedAgent, ParallelWorkflow, SequentialWorkflow,
        tree::AgentTreeNode,
    },
    session::model::Session,
    tools::{
        ToolBox,
        agent_tool::{AgentTool, WorkflowTool},
    },
};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let transfer = args.first().is_some_and(|s| s == "--transfer");
    let delegate = args.first().is_some_and(|s| s == "--delegate");
    let delegate_workflow = args.first().is_some_and(|s| s == "--delegate-workflow");
    let parallel = args.first().is_some_and(|s| s == "--parallel");
    let synthesize = args.first().is_some_and(|s| s == "--synthesize");
    let repeat = args.first().is_some_and(|s| s == "--loop");
    let chat = args.first().is_some_and(|s| s == "--chat");
    if transfer || delegate || delegate_workflow || parallel || synthesize || repeat || chat {
        args.remove(0);
    }
    let input = args.join(" ");
    if input.is_empty() && !chat {
        anyhow::bail!(
            "用法: cargo run --bin multi_agent -- [--transfer|--delegate|--delegate-workflow|--parallel|--synthesize|--loop] 问题，或 --chat"
        );
    }
    let model = std::env::var("AGENT_MODEL").unwrap_or_else(|_| DEEPSEEK_FLASH_4_1.into());
    if chat {
        return mika::terminal::run(Vec::new()).await;
    }
    if delegate_workflow {
        let drafter = Agent::new(
            &model,
            Some("根据用户要求给出初稿。"),
            Arc::new(ToolBox::new()),
        );
        let reviewer = Agent::new(
            &model,
            Some("审查并改进初稿，返回最终结果。"),
            Arc::new(ToolBox::new()),
        );
        let workflow = Arc::new(SequentialWorkflow {
            name: "writing_review".into(),
            nodes: vec![
                Arc::new(NamedAgent::new("draft", drafter)),
                Arc::new(NamedAgent::new("review", reviewer)),
            ],
        });
        let mut toolbox = ToolBox::new();
        toolbox.insert(
            "writing_workflow".into(),
            Box::new(WorkflowTool::new(
                "writing_workflow",
                "Delegate writing to a drafting and review workflow.",
                workflow,
            )),
        );
        let coordinator = Agent::new(
            &model,
            Some("写作或改写任务必须调用 writing_workflow 工具，并根据工具结果答复。"),
            Arc::new(toolbox),
        );
        let result = coordinator
            .run(Some(&input), &uuid::Uuid::new_v4().to_string(), None)
            .await?;
        let delegated = result.context.session.events.iter().flat_map(|e| &e.content).any(|item| matches!(item, mika::agent::ContentItem::ToolCall(call) if call.name == "writing_workflow"));
        eprintln!("已调用写作工作流: {delegated}");
        let successful = result.context.session.events.iter().flat_map(|e| &e.content).any(|item| matches!(item, mika::agent::ContentItem::ToolResult { name, status: mika::agent::ToolResultStatus::Success, .. } if name == "writing_workflow"));
        eprintln!("写作工作流执行成功: {successful}");
        println!("{}", result.output.unwrap_or_default());
        return Ok(());
    }
    if parallel || synthesize || repeat {
        let make_agent = |instruction: &str| {
            Agent::new(
                &model,
                Some(instruction.to_owned()),
                Arc::new(ToolBox::new()),
            )
        };
        let first: Arc<dyn AgentNode> = Arc::new(NamedAgent::new(
            "analysis",
            make_agent("分析用户问题并给出可靠的初步答案。"),
        ));
        let second: Arc<dyn AgentNode> = Arc::new(NamedAgent::new(
            "review",
            make_agent("从另一个角度审查问题，指出可能的错误和遗漏。"),
        ));
        let workflow: Box<dyn AgentNode> = if synthesize {
            let research: Arc<dyn AgentNode> = Arc::new(ParallelWorkflow {
                name: "research".into(),
                nodes: vec![first, second],
            });
            let writer: Arc<dyn AgentNode> = Arc::new(NamedAgent::new(
                "synthesis",
                make_agent("结合先前两个分支的结果，给用户简洁准确的最终答复。"),
            ));
            Box::new(SequentialWorkflow {
                name: "synthesis".into(),
                nodes: vec![research, writer],
            })
        } else if parallel {
            Box::new(ParallelWorkflow {
                name: "parallel".into(),
                nodes: vec![first, second],
            })
        } else {
            Box::new(LoopWorkflow {
                name: "refine".into(),
                node: Arc::new(SequentialWorkflow {
                    name: "review_cycle".into(),
                    nodes: vec![first, second],
                }),
                max_iterations: 2,
                stop: Arc::new(|_, _| false),
            })
        };
        let context = ExecutionContext::new(Session::new(uuid::Uuid::new_v4().to_string(), None));
        let result = workflow.execute(Some(input), context).await?;
        println!("{}", result.output.unwrap_or_default());
        return Ok(());
    }
    if delegate {
        let child = Arc::new(Agent::new(
            &model,
            Some("你是写作专家，认真处理委托并给出结果。"),
            Arc::new(ToolBox::new()),
        ));
        let tool = AgentTool::new(
            "writing_specialist",
            "Delegate writing and editing tasks to the writing specialist.",
            child,
        );
        let mut toolbox = ToolBox::new();
        toolbox.insert("writing_specialist".into(), Box::new(tool));
        let coordinator = Agent::new(
            &model,
            Some("用户要求写作或改写时必须调用 writing_specialist 工具，结合工具结果答复用户。"),
            Arc::new(toolbox),
        );
        let result = coordinator
            .run(Some(&input), &uuid::Uuid::new_v4().to_string(), None)
            .await?;
        let delegated = result.context.session.events.iter().flat_map(|e| &e.content).any(|item| matches!(item, mika::agent::ContentItem::ToolCall(call) if call.name == "writing_specialist"));
        eprintln!("已调用写作子 Agent: {delegated}");
        println!("{}", result.output.unwrap_or_default());
        return Ok(());
    }
    if transfer {
        let router = Agent::new(
            &model,
            Some(
                "将需要计算的问题转交 math 专家，需要文字写作或修改的问题转交 writing 专家。其他问题直接回答。",
            ),
            Arc::new(ToolBox::new()),
        );
        let math = Agent::new(
            &model,
            Some("你是数学专家，回答用户的问题。"),
            Arc::new(ToolBox::new()),
        );
        let writing = Agent::new(
            &model,
            Some("你是写作专家，回答用户的问题。"),
            Arc::new(ToolBox::new()),
        );
        let workflow = AgentTreeNode::new("router", "分派任务", router)
            .with_children(vec![
                AgentTreeNode::new("math", "数学和计算", math),
                AgentTreeNode::new("writing", "文字写作与修改", writing),
            ])
            .build(4)?;
        let context = ExecutionContext::new(Session::new(uuid::Uuid::new_v4().to_string(), None));
        let result = workflow.execute(Some(input), context).await?;
        if let Some(history) = result
            .context
            .session
            .state
            .get("workflow:tree:router:history")
        {
            eprintln!("转交记录: {history}");
        }
        println!("{}", result.output.unwrap_or_default());
        return Ok(());
    }
    let analyst = Agent::new(
        &model,
        Some("分析用户问题，给出清晰的推理和初步答案，供下一个助手审查。"),
        Arc::new(ToolBox::new()),
    );
    let reviewer = Agent::new(
        &model,
        Some("审查上一个助手的回答，纠正错误并给用户最终答案。"),
        Arc::new(ToolBox::new()),
    );
    let workflow = SequentialWorkflow {
        name: "review".into(),
        nodes: vec![
            Arc::new(NamedAgent::new("analyst", analyst)),
            Arc::new(NamedAgent::new("reviewer", reviewer)),
        ],
    };
    let context = ExecutionContext::new(Session::new(uuid::Uuid::new_v4().to_string(), None));
    let result = workflow.execute(Some(input), context).await?;
    println!("{}", result.output.unwrap_or_default());
    Ok(())
}
