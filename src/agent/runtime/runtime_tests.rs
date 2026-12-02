//! 覆盖 Agent 的关键运行分支，包括工具审批恢复、终止条件和回复持久化。

use crate::agent::event::ToolCall;
use crate::tool::{ToolBox, final_answer::FinalAnswerTool};
use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls, ChatCompletionRequestMessage,
    FunctionCall,
};
use serde_json::Value;
use std::sync::Arc;

use super::*;
use crate::{session::model::Session, tools::tool::Tool};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn model_identity_comes_from_the_runtime_model_id() -> anyhow::Result<()> {
    for model in ["deepseek-flash", "provider/custom-model"] {
        let agent = Agent::new(model, Some("Use brief answers."), Arc::new(ToolBox::new()));
        let messages = agent.build_messages(&LlmRequest {
            instructions: Vec::new(),
            contents: Vec::new(),
        })?;
        let request = serde_json::to_value(messages)?;
        let system = request[0]["content"].as_str().unwrap();
        assert!(system.contains(model));
        assert!(system.contains("Use brief answers."));

        let mut context = ExecutionContext::new(Session::new("identity".into(), None));
        push_user_message(&mut context, "请问，你是什么模型？");
        let client = async_openai::Client::with_config(
            async_openai::config::OpenAIConfig::new()
                .with_api_base("http://127.0.0.1:9")
                .with_api_key("local-test-key"),
        );
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            agent.run_with_client(context, &client),
        )
        .await??;
        assert!(result.output.unwrap().contains(model));
    }
    Ok(())
}

#[tokio::test]
async fn registered_final_answer_ends_normal_agent_turn() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[derive(schemars::JsonSchema, serde::Deserialize)]
    struct Answer {
        total: u32,
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut length = None;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = Some(value.trim().parse().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        reader.read_exact(&mut body).await.unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["tools"][0]["function"]["name"], FINAL_ANSWER);
        let reply = serde_json::json!({
            "id": "chatcmpl-test",
            "object": "chat.completion",
            "created": 1,
            "model": "test",
            "choices": [{
                "index": 0,
                "finish_reason": "tool_calls",
                "message": {"role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_test",
                    "type": "function",
                    "function": {"name": FINAL_ANSWER, "arguments": "{\"total\":42}"}
                }]}
            }]
        })
        .to_string();
        reader.get_mut().write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        ).as_bytes()).await.unwrap();
    });
    let config = async_openai::config::OpenAIConfig::new()
        .with_api_base(base)
        .with_api_key("local-test-key");
    let client = async_openai::Client::with_config(config);
    let mut tools = ToolBox::new();
    tools.insert(
        FINAL_ANSWER.into(),
        Box::new(FinalAnswerTool::<Answer>::new()),
    );
    let agent = Agent::new("test", Some("Return the total"), Arc::new(tools)).with_max_steps(1);
    let mut context = ExecutionContext::new(Session::new("test-final".into(), None));
    push_user_message(&mut context, "Return 42");
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        agent.run_with_client(context, &client),
    )
    .await
    .unwrap()
    .unwrap();
    server.await.unwrap();
    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(
        serde_json::from_str::<Answer>(&result.output.unwrap())
            .unwrap()
            .total,
        42
    );
}
struct ConfirmTool(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl Tool for ConfirmTool {
    fn name(&self) -> &str {
        "guarded"
    }
    fn description(&self) -> &str {
        "test"
    }
    fn parameters(&self) -> Value {
        serde_json::json!({"type":"object"})
    }
    fn requires_confirmation(&self) -> bool {
        true
    }
    async fn execute(&self, _: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok("done".into())
    }
}
fn function_call(id: &str, name: &str, args: &str) -> ChatCompletionMessageToolCalls {
    ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
        id: id.into(),
        function: FunctionCall {
            name: name.into(),
            arguments: args.into(),
        },
    })
}
#[tokio::test]
async fn pending_confirmation_is_preserved_and_executes_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolBox::new();
    tools.insert("guarded".into(), Box::new(ConfirmTool(calls.clone())));
    let agent = Agent::new("test", Some("test"), Arc::new(tools));
    let mut ctx = ExecutionContext::new(Session::new("test".into(), None));
    let tool_calls = vec![function_call("1", "guarded", "{}")];
    agent.record_tool_calls(&mut ctx, &tool_calls);
    agent
        .execute_tool_calls(&mut ctx, &tool_calls)
        .await
        .unwrap();
    agent.resolve_confirmations(&mut ctx).await.unwrap();
    assert!(ctx.state_mut().contains_key("pending_tool_calls"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let pending = agent
        .run_structured_in_context::<serde_json::Value>(ctx)
        .await
        .unwrap();
    assert_eq!(pending.status, AgentStatus::PendingConfirmation);
    let mut ctx = pending.context;
    ctx.state_mut().insert(
        "tool_confirmations".into(),
        serde_json::to_value(vec![ToolConfirmation {
            tool_call_id: "1".into(),
            reason: None,
            approved: true,
            modified_arguments: None,
        }])
        .unwrap(),
    );
    agent.resolve_confirmations(&mut ctx).await.unwrap();
    agent.resolve_confirmations(&mut ctx).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!ctx.state_mut().contains_key("pending_tool_calls"));
}

#[tokio::test]
async fn waiting_for_confirmation_keeps_step_budget_and_rejects_new_input() {
    let agent = Agent::new("test", Some("test"), Arc::new(ToolBox::new()));
    let mut ctx = ExecutionContext::new(Session::new("test".into(), None));
    ctx.state_mut()
        .insert("pending_tool_calls".into(), serde_json::json!([]));
    ctx.state_mut()
        .insert("agent_pending_steps".into(), serde_json::json!(3));
    let first = agent.run_in_context(ctx).await.unwrap();
    assert_eq!(first.context.current_step, 3);
    let second = agent.run_in_context(first.context).await.unwrap();
    assert_eq!(second.context.current_step, 3);
    agent
        .session_manager
        .save(second.context.session)
        .await
        .unwrap();
    assert!(agent.run(Some("new message"), "test", None).await.is_err());
}

#[tokio::test]
async fn confirmed_tool_is_saved_even_when_step_budget_is_exhausted() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolBox::new();
    tools.insert("guarded".into(), Box::new(ConfirmTool(calls.clone())));
    let agent = Agent::new("test", Some("test"), Arc::new(tools)).with_max_steps(1);
    let mut ctx = ExecutionContext::new(Session::new("budget".into(), None));
    let tool_calls = vec![function_call("1", "guarded", "{}")];
    agent.record_tool_calls(&mut ctx, &tool_calls);
    agent
        .execute_tool_calls(&mut ctx, &tool_calls)
        .await
        .unwrap();
    ctx.state_mut()
        .insert("agent_pending_steps".into(), serde_json::json!(1));
    ctx.state_mut().insert(
        "tool_confirmations".into(),
        serde_json::to_value(vec![ToolConfirmation {
            tool_call_id: "1".into(),
            reason: None,
            approved: true,
            modified_arguments: None,
        }])
        .unwrap(),
    );
    assert!(agent.run_in_context(ctx).await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let saved = agent.session_manager.get("budget").await.unwrap().unwrap();
    assert!(!saved.state.contains_key("pending_tool_calls"));
    assert!(saved.events.iter().flat_map(|e| &e.content).any(
        |item| matches!(item, ContentItem::ToolResult { tool_call_id, .. } if tool_call_id == "1")
    ));
}
#[tokio::test]
async fn transfers_validate_targets_and_record_every_result() {
    let agent = Agent::new("test", Some("test"), Arc::new(ToolBox::new()))
        .with_transfer_targets(vec![("math".into(), "math".into())]);
    let mut ctx = ExecutionContext::new(Session::new("test".into(), None));
    let calls = vec![
        function_call("1", "transfer_to_agent", r#"{"agent_name":"math"}"#),
        function_call("2", "transfer_to_agent", r#"{"agent_name":"unknown"}"#),
    ];
    agent.execute_tool_calls(&mut ctx, &calls).await.unwrap();
    assert_eq!(ctx.state_mut()["agent_transfer_to"], "math");
    let results: Vec<_> = ctx
        .session
        .events
        .iter()
        .flat_map(|e| &e.content)
        .filter(|i| matches!(i, ContentItem::ToolResult { .. }))
        .collect();
    assert_eq!(results.len(), 2);
}

#[test]
fn named_agent_marks_its_tool_events() {
    let agent = Agent::new("test", Some("test"), Arc::new(ToolBox::new())).with_name("researcher");
    let mut ctx = ExecutionContext::new(Session::new("test".into(), None));
    agent.record_tool_calls(&mut ctx, &[function_call("1", "search", "{}")]);
    assert_eq!(ctx.session.events[0].author, "researcher");
}

#[test]
fn assistant_messages_are_not_merged_with_later_tool_batches() {
    let agent = Agent::new("test", None::<String>, Arc::new(ToolBox::new()));
    let request = LlmRequest {
        instructions: vec![],
        contents: vec![
            ContentItem::Message {
                role: "assistant".into(),
                content: "branch one finished".into(),
            },
            ContentItem::ToolCall(ToolCall {
                tool_call_id: "a".into(),
                name: "tool".into(),
                arguments: serde_json::json!({}),
            }),
            ContentItem::ToolCall(ToolCall {
                tool_call_id: "b".into(),
                name: "tool".into(),
                arguments: serde_json::json!({}),
            }),
        ],
    };
    let messages = agent.build_messages(&request).unwrap();
    let [
        ChatCompletionRequestMessage::System(_),
        ChatCompletionRequestMessage::Assistant(first),
        ChatCompletionRequestMessage::Assistant(second),
    ] = messages.as_slice()
    else {
        panic!("expected a system message followed by two assistant messages")
    };
    assert!(first.tool_calls.is_none());
    assert_eq!(second.tool_calls.as_ref().unwrap().len(), 2);
}
