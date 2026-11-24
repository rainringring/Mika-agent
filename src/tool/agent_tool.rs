//! 将子 Agent 或工作流包装成协调者可调用的工具，在独立会话运行后返回文本结果，并按配置处理子流程审批。
//! Expose an isolated child agent as a tool for a coordinating agent.
use crate::{
    agent::{
        context::ExecutionContext,
        runtime::{Agent, AgentStatus},
    },
    tool::tool::Tool,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct AgentTool {
    pub name: String,
    pub description: String,
    pub agent: Arc<Agent>,
    pub confirm_delegation: bool,
    pub auto_approve_child_tools: bool,
    parameters: Value,
    validate: Option<fn(Value) -> anyhow::Result<String>>,
}
impl AgentTool {
    pub fn new(name: impl Into<String>, description: impl Into<String>, agent: Arc<Agent>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            agent,
            confirm_delegation: false,
            auto_approve_child_tools: false,
            parameters: json!({"type":"object","properties":{"request":{"type":"string","description":"Task to delegate"}},"required":["request"]}),
            validate: None,
        }
    }
    pub fn with_confirmation(mut self, required: bool) -> Self {
        self.confirm_delegation = required;
        self
    }
    pub fn with_auto_approve_child_tools(mut self, enabled: bool) -> Self {
        self.auto_approve_child_tools = enabled;
        self
    }
    pub fn with_input_schema<
        T: schemars::JsonSchema + serde::de::DeserializeOwned + serde::Serialize,
    >(
        mut self,
    ) -> Self {
        self.parameters =
            serde_json::to_value(schemars::schema_for!(T)).expect("schema serialization");
        self.validate = Some(|value| {
            let typed: T = serde_json::from_value(value)?;
            Ok(serde_json::to_string(&typed)?)
        });
        self
    }
}
#[async_trait::async_trait]
impl Tool for AgentTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> Value {
        self.parameters.clone()
    }
    fn requires_confirmation(&self) -> bool {
        self.confirm_delegation
    }
    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: Value = serde_json::from_str(args_json)?;
        let request = if let Some(validate) = self.validate {
            validate(args)?
        } else {
            args.get("request")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("request must be a non-empty string"))?
                .to_owned()
        };
        // 每次委派创建独立会话，子 Agent 依据传入的请求执行，并把结果作为工具文本返回给协调者。
        let session = format!("child-{}", uuid::Uuid::new_v4());
        let mut result = self.agent.run(Some(&request), &session, None).await?;
        let mut confirmation_rounds = 0;
        loop {
            match result.status {
                AgentStatus::Complete => {
                    return result
                        .output
                        .ok_or_else(|| anyhow::anyhow!("child agent returned no output"));
                }
                AgentStatus::PendingConfirmation if self.auto_approve_child_tools => {
                    confirmation_rounds += 1;
                    if confirmation_rounds > 10 {
                        anyhow::bail!("child agent exceeded confirmation limit");
                    }
                    let confirmations = result
                        .pending_tool_calls
                        .iter()
                        .map(|pending| crate::agent::confirmation::ToolConfirmation {
                            tool_call_id: pending.tool_call.tool_call_id.clone(),
                            reason: Some(
                                "automatically approved by agent tool configuration".into(),
                            ),
                            approved: true,
                            modified_arguments: None,
                        })
                        .collect();
                    result = self.agent.run(None, &session, Some(confirmations)).await?;
                    continue;
                }
                AgentStatus::PendingConfirmation => {
                    anyhow::bail!("child agent requires tool confirmation; delegation stopped")
                }
                AgentStatus::TransferRequested => {
                    anyhow::bail!("child agent requested a transfer without a transfer workflow")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolBox;
    #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    struct Query {
        topic: String,
    }
    #[test]
    fn supports_typed_schema_and_confirmation() {
        let child = Arc::new(Agent::new("test", Some("test"), Arc::new(ToolBox::new())));
        let tool = AgentTool::new("research", "research topics", child)
            .with_input_schema::<Query>()
            .with_confirmation(true);
        assert_eq!(tool.parameters()["properties"]["topic"]["type"], "string");
        assert!(tool.requires_confirmation());
        assert!((tool.validate.unwrap())(json!({"topic":"rust"})).is_ok());
        assert!((tool.validate.unwrap())(json!({"topic":1})).is_err());
    }
}

/// Expose a complete workflow as a tool, using an isolated child session.
pub struct WorkflowTool {
    name: String,
    description: String,
    workflow: Arc<dyn crate::multi_agent::AgentNode>,
    confirm_delegation: bool,
    auto_approve_child_tools: bool,
}
impl WorkflowTool {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        workflow: Arc<dyn crate::multi_agent::AgentNode>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            workflow,
            confirm_delegation: false,
            auto_approve_child_tools: false,
        }
    }
    pub fn with_confirmation(mut self, required: bool) -> Self {
        self.confirm_delegation = required;
        self
    }
    pub fn with_auto_approve_child_tools(mut self, enabled: bool) -> Self {
        self.auto_approve_child_tools = enabled;
        self
    }
}
#[async_trait::async_trait]
impl Tool for WorkflowTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"request":{"type":"string","description":"Task to delegate to the workflow"}},"required":["request"]})
    }
    fn requires_confirmation(&self) -> bool {
        self.confirm_delegation
    }
    async fn execute(&self, args_json: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        let args: Value = serde_json::from_str(args_json)?;
        let input = args
            .get("request")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("request must be a non-empty string"))?
            .to_owned();
        let session = crate::session::model::Session::new(
            format!("workflow-child-{}", uuid::Uuid::new_v4()),
            None,
        );
        let mut result = self
            .workflow
            .execute(Some(input), ExecutionContext::new(session))
            .await?;
        let mut confirmation_rounds = 0;
        loop {
            match result.status {
                AgentStatus::Complete => {
                    return result
                        .output
                        .ok_or_else(|| anyhow::anyhow!("workflow completed without output"));
                }
                AgentStatus::TransferRequested => {
                    anyhow::bail!("workflow returned an unresolved transfer")
                }
                AgentStatus::PendingConfirmation if !self.auto_approve_child_tools => {
                    anyhow::bail!("child workflow requires tool confirmation; delegation stopped")
                }
                AgentStatus::PendingConfirmation => {
                    confirmation_rounds += 1;
                    if confirmation_rounds > 10 {
                        anyhow::bail!("child workflow exceeded confirmation limit");
                    }
                    if result.pending_tool_calls.is_empty() {
                        anyhow::bail!("child workflow returned no pending calls");
                    }
                    let confirmations: Vec<_> = result
                        .pending_tool_calls
                        .iter()
                        .map(|pending| crate::agent::confirmation::ToolConfirmation {
                            tool_call_id: pending.tool_call.tool_call_id.clone(),
                            reason: Some(
                                "automatically approved by workflow tool configuration".into(),
                            ),
                            approved: true,
                            modified_arguments: None,
                        })
                        .collect();
                    result.context.state_mut().insert(
                        "tool_confirmations".into(),
                        serde_json::to_value(confirmations)?,
                    );
                    result = self.workflow.execute(None, result.context).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod workflow_tool_tests {
    use super::*;
    use crate::{agent::runtime::AgentResult, multi_agent::AgentNode, session::model::Session};
    struct EchoWorkflow;
    struct ConfirmationWorkflow;
    #[async_trait::async_trait]
    impl AgentNode for ConfirmationWorkflow {
        fn name(&self) -> &str {
            "confirmation"
        }
        async fn execute(
            &self,
            _: Option<String>,
            mut context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            if context.state_mut().remove("tool_confirmations").is_some() {
                return Ok(AgentResult {
                    output: Some("confirmed".into()),
                    context,
                    status: AgentStatus::Complete,
                    pending_tool_calls: vec![],
                });
            }
            let pending = crate::agent::confirmation::PendingToolCall {
                confirmation_message: "confirm".into(),
                tool_call: crate::agent::event::ToolCall {
                    tool_call_id: "call".into(),
                    name: "guarded".into(),
                    arguments: json!({}),
                },
            };
            Ok(AgentResult {
                output: None,
                context,
                status: AgentStatus::PendingConfirmation,
                pending_tool_calls: vec![pending],
            })
        }
    }
    #[async_trait::async_trait]
    impl AgentNode for EchoWorkflow {
        fn name(&self) -> &str {
            "echo"
        }
        async fn execute(
            &self,
            input: Option<String>,
            context: ExecutionContext,
        ) -> anyhow::Result<AgentResult> {
            assert!(context.session.session_id.starts_with("workflow-child-"));
            assert!(!context.session.state.contains_key("parent_secret"));
            Ok(AgentResult {
                output: input,
                context,
                status: AgentStatus::Complete,
                pending_tool_calls: vec![],
            })
        }
    }
    #[tokio::test]
    async fn delegates_in_isolated_context_and_validates_input() {
        let tool = WorkflowTool::new("workflow", "delegate", Arc::new(EchoWorkflow))
            .with_confirmation(true);
        let mut context = ExecutionContext::new(Session::new("parent".into(), None));
        context
            .state_mut()
            .insert("parent_secret".into(), json!("secret"));
        assert!(tool.requires_confirmation());
        assert_eq!(
            tool.execute(r#"{"request":"hello"}"#, &context)
                .await
                .unwrap(),
            "hello"
        );
        assert!(tool.execute(r#"{"request":""}"#, &context).await.is_err());
        assert!(tool.execute("not json", &context).await.is_err());
    }

    #[tokio::test]
    async fn child_confirmation_requires_explicit_auto_approval() {
        let context = ExecutionContext::new(Session::new("parent".into(), None));
        let tool = WorkflowTool::new("workflow", "delegate", Arc::new(ConfirmationWorkflow));
        assert!(tool.execute(r#"{"request":"go"}"#, &context).await.is_err());
        let tool = tool.with_auto_approve_child_tools(true);
        assert_eq!(
            tool.execute(r#"{"request":"go"}"#, &context).await.unwrap(),
            "confirmed"
        );
    }
}
