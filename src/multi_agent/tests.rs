//! 验证多 Agent 节点之间的上下文传递，以及暂停审批后恢复同一工作流的行为。

use super::*;
use crate::agent::{
    context::ExecutionContext,
    runtime::{AgentResult, AgentStatus},
};
use async_trait::async_trait;
use std::sync::Arc;

mod workflow_behavior {
    use super::*;
    use crate::session::model::Session;
    struct Echo(&'static str);
    #[async_trait]
    impl AgentNode for Echo {
        fn name(&self) -> &str {
            self.0
        }
        async fn execute(
            &self,
            input: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            let input = input
                .or_else(|| {
                    context
                        .session
                        .events
                        .iter()
                        .rev()
                        .flat_map(|e| e.content.iter())
                        .find_map(|item| match item {
                            crate::agent::ContentItem::Message { role, content }
                                if role == "user" =>
                            {
                                Some(content.clone())
                            }
                            _ => None,
                        })
                })
                .unwrap_or_default();
            let output = format!("{}:{}", self.0, input);
            context.add_event(crate::agent::Event::new(
                context.execution_id.clone(),
                self.0,
                vec![crate::agent::ContentItem::Message {
                    role: "assistant".into(),
                    content: output.clone(),
                }],
            ));
            Ok(AgentResult {
                output: Some(output),
                context,
                status: AgentStatus::Complete,
                pending_tool_calls: vec![],
            })
        }
    }
    fn context() -> ExecutionContext {
        ExecutionContext::new(Session::new("test".into(), None))
    }
    #[tokio::test]
    async fn sequential_passes_previous_output() {
        let workflow = SequentialWorkflow {
            name: "seq".into(),
            nodes: vec![Arc::new(Echo("one")), Arc::new(Echo("two"))],
        };
        let result = workflow
            .execute(Some("input".into()), context())
            .await
            .unwrap();
        assert_eq!(result.output.as_deref(), Some("two:one:input"));
    }
    #[tokio::test]
    async fn parallel_collects_branches_in_order() {
        let workflow = ParallelWorkflow {
            name: "parallel".into(),
            nodes: vec![Arc::new(Echo("one")), Arc::new(Echo("two"))],
        };
        let result = workflow
            .execute(Some("input".into()), context())
            .await
            .unwrap();
        assert_eq!(
            result.output.as_deref(),
            Some("[one]\none:input\n\n[two]\ntwo:input")
        );
        assert_eq!(result.context.session.events.len(), 3);
        assert_eq!(result.context.session.events[1].author, "one");
        assert_eq!(result.context.session.events[2].author, "two");
    }
    #[tokio::test]
    async fn loop_honors_stop_condition() {
        let workflow = LoopWorkflow {
            name: "loop".into(),
            node: Arc::new(Echo("x")),
            max_iterations: 4,
            stop: Arc::new(|_, i| i == 2),
        };
        let result = workflow
            .execute(Some("input".into()), context())
            .await
            .unwrap();
        assert_eq!(result.output.as_deref(), Some("x:x:input"));
    }
}

mod continuation_tests {
    use super::*;
    use crate::session::model::Session;
    struct Pause;
    #[async_trait]
    impl AgentNode for Pause {
        fn name(&self) -> &str {
            "pause"
        }
        async fn execute(
            &self,
            _: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            let resumed = context.state_mut().remove("resume").is_some();
            Ok(AgentResult {
                output: resumed.then(|| "resumed".to_string()),
                context,
                status: if resumed {
                    AgentStatus::Complete
                } else {
                    AgentStatus::PendingConfirmation
                },
                pending_tool_calls: vec![],
            })
        }
    }
    struct Transfer;
    #[async_trait]
    impl AgentNode for Transfer {
        fn name(&self) -> &str {
            "router"
        }
        async fn execute(
            &self,
            _: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            context
                .state_mut()
                .insert("agent_transfer_to".into(), serde_json::json!("specialist"));
            Ok(AgentResult {
                output: None,
                context,
                status: AgentStatus::TransferRequested,
                pending_tool_calls: vec![],
            })
        }
    }
    struct Specialist;
    #[async_trait]
    impl AgentNode for Specialist {
        fn name(&self) -> &str {
            "specialist"
        }
        async fn execute(
            &self,
            _: Option<String>,
            context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            Ok(AgentResult {
                output: Some("done".into()),
                context,
                status: AgentStatus::Complete,
                pending_tool_calls: vec![],
            })
        }
    }
    fn context() -> ExecutionContext {
        ExecutionContext::new(Session::new("test".into(), None))
    }
    #[tokio::test]
    async fn sequential_resumes_pending_node() {
        let workflow = SequentialWorkflow {
            name: "seq".into(),
            nodes: vec![Arc::new(Pause), Arc::new(Specialist)],
        };
        let mut result = workflow.execute(None, context()).await.unwrap();
        assert_eq!(result.status, AgentStatus::PendingConfirmation);
        result
            .context
            .state_mut()
            .insert("resume".into(), serde_json::json!(true));
        let result = workflow.execute(None, result.context).await.unwrap();
        assert_eq!(result.output.as_deref(), Some("done"));
    }
    #[tokio::test]
    async fn transfer_routes_and_enforces_limit() {
        let mut workflow = TransferWorkflow {
            name: "route".into(),
            entry: "router".into(),
            nodes: vec![Arc::new(Transfer), Arc::new(Specialist)],
            max_transfers: 1,
        };
        assert_eq!(
            workflow
                .execute(None, context())
                .await
                .unwrap()
                .output
                .as_deref(),
            Some("done")
        );
        workflow.max_transfers = 0;
        assert!(workflow.execute(None, context()).await.is_err());
    }

    #[tokio::test]
    async fn transfer_rejects_duplicate_names_and_missing_entry() {
        let mut workflow = TransferWorkflow {
            name: "route".into(),
            entry: "router".into(),
            nodes: vec![Arc::new(Transfer), Arc::new(Transfer)],
            max_transfers: 1,
        };
        assert!(workflow.execute(None, context()).await.is_err());
        workflow.nodes = vec![Arc::new(Specialist)];
        assert!(workflow.execute(None, context()).await.is_err());
    }

    #[tokio::test]
    async fn transfer_resumes_same_agent_after_confirmation() {
        let workflow = TransferWorkflow {
            name: "route".into(),
            entry: "pause".into(),
            nodes: vec![Arc::new(Pause)],
            max_transfers: 2,
        };
        let mut pending = workflow.execute(None, context()).await.unwrap();
        assert_eq!(pending.status, AgentStatus::PendingConfirmation);
        pending
            .context
            .state_mut()
            .insert("resume".into(), serde_json::json!(true));
        let result = workflow.execute(None, pending.context).await.unwrap();
        assert_eq!(result.output.as_deref(), Some("resumed"));
    }

    #[tokio::test]
    async fn loop_resumes_iteration_after_confirmation() {
        let workflow = LoopWorkflow {
            name: "repeat".into(),
            node: Arc::new(Pause),
            max_iterations: 2,
            stop: Arc::new(|_, iteration| iteration == 1),
        };
        let mut pending = workflow.execute(None, context()).await.unwrap();
        assert_eq!(pending.status, AgentStatus::PendingConfirmation);
        pending
            .context
            .state_mut()
            .insert("resume".into(), serde_json::json!(true));
        let result = workflow.execute(None, pending.context).await.unwrap();
        assert_eq!(result.output.as_deref(), Some("resumed"));
    }
}
