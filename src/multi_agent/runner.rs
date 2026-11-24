//! 负责从会话恢复执行上下文、接入用户消息或审批，并启动组装好的工作流。
//! Session-aware entry point for reusable multi-agent workflows.
use super::AgentNode;
use crate::{
    agent::{
        confirmation::ToolConfirmation,
        context::{ExecutionContext, TurnObserver},
        runtime::AgentResult,
    },
    session::{
        manager::{InMemorySessionManager, SessionManager},
        model::Session,
    },
};
use std::sync::Arc;

pub struct WorkflowRunner {
    workflow: Arc<dyn AgentNode>,
    sessions: Box<dyn SessionManager>,
}
impl WorkflowRunner {
    pub fn new(workflow: Arc<dyn AgentNode>) -> Self {
        Self {
            workflow,
            sessions: Box::new(InMemorySessionManager::new()),
        }
    }
    pub fn with_session_manager(mut self, sessions: impl SessionManager + 'static) -> Self {
        self.sessions = Box::new(sessions);
        self
    }
    pub async fn session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Option<crate::session::model::Session>> {
        self.sessions.get(session_id).await
    }
    pub async fn restore(&self, session: Session) -> anyhow::Result<()> {
        self.sessions.save(session).await
    }
    /// Start a turn, or resume it with confirmations and no new user input.
    pub async fn run(
        &self,
        session_id: &str,
        input: Option<&str>,
        confirmations: Option<Vec<ToolConfirmation>>,
    ) -> anyhow::Result<AgentResult> {
        self.run_observed(session_id, input, confirmations, None)
            .await
    }

    pub async fn run_observed(
        &self,
        session_id: &str,
        input: Option<&str>,
        confirmations: Option<Vec<ToolConfirmation>>,
        observer: Option<TurnObserver>,
    ) -> anyhow::Result<AgentResult> {
        let session = self.sessions.get_or_creat(session_id, None).await?;
        let waiting = session.state.contains_key("pending_tool_calls");
        if waiting && input.is_some() {
            anyhow::bail!("resolve pending tool confirmations before starting a new turn");
        }
        if !waiting && confirmations.is_some() {
            anyhow::bail!("no pending tool calls to confirm");
        }
        let mut context = ExecutionContext::new(session);
        context.observer = observer;
        if let Some(confirmations) = confirmations {
            context.state_mut().insert(
                "tool_confirmations".into(),
                serde_json::to_value(confirmations)?,
            );
        }
        let result = self
            .workflow
            .execute(input.map(str::to_owned), context)
            .await?;
        self.sessions.save(result.context.session.clone()).await?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{
            event::{ContentItem, Event},
            runtime::AgentStatus,
        },
        multi_agent::AgentNode,
    };
    struct Echo;
    struct Pausing;
    #[async_trait::async_trait]
    impl AgentNode for Pausing {
        fn name(&self) -> &str {
            "pausing"
        }
        async fn execute(
            &self,
            _: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            if context.state_mut().remove("tool_confirmations").is_some() {
                context.state_mut().remove("pending_tool_calls");
                return Ok(AgentResult {
                    output: Some("resumed".into()),
                    context,
                    status: AgentStatus::Complete,
                    pending_tool_calls: vec![],
                });
            }
            context
                .state_mut()
                .insert("pending_tool_calls".into(), serde_json::json!([]));
            Ok(AgentResult {
                output: None,
                context,
                status: AgentStatus::PendingConfirmation,
                pending_tool_calls: vec![],
            })
        }
    }
    #[async_trait::async_trait]
    impl AgentNode for Echo {
        fn name(&self) -> &str {
            "echo"
        }
        async fn execute(
            &self,
            input: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            if let Some(input) = input {
                context.add_event(Event::new(
                    context.execution_id.clone(),
                    "user",
                    vec![ContentItem::Message {
                        role: "user".into(),
                        content: input,
                    }],
                ));
            }
            let count = context.session.events.len();
            Ok(AgentResult {
                output: Some(count.to_string()),
                context,
                status: AgentStatus::Complete,
                pending_tool_calls: vec![],
            })
        }
    }
    #[tokio::test]
    async fn sessions_retain_history_and_are_isolated() {
        let runner = WorkflowRunner::new(Arc::new(Echo));
        assert_eq!(
            runner
                .run("a", Some("first"), None)
                .await
                .unwrap()
                .output
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            runner
                .run("a", Some("second"), None)
                .await
                .unwrap()
                .output
                .as_deref(),
            Some("2")
        );
        assert_eq!(
            runner
                .run("b", Some("separate"), None)
                .await
                .unwrap()
                .output
                .as_deref(),
            Some("1")
        );
        assert!(runner.run("b", None, Some(vec![])).await.is_err());
    }

    #[tokio::test]
    async fn pending_turn_is_saved_and_resumed_without_new_message() {
        let runner = WorkflowRunner::new(Arc::new(Pausing));
        assert_eq!(
            runner.run("a", Some("start"), None).await.unwrap().status,
            AgentStatus::PendingConfirmation
        );
        assert!(runner.run("a", Some("new input"), None).await.is_err());
        assert_eq!(
            runner
                .run("a", None, Some(vec![]))
                .await
                .unwrap()
                .output
                .as_deref(),
            Some("resumed")
        );
    }
}
