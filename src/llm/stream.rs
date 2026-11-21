use std::collections::BTreeMap;

use async_openai::{
    error::{OpenAIError, StreamError},
    types::chat::{
        ChatChoiceStream, ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
        CompletionUsage, CreateChatCompletionRequest, FinishReason,
    },
};
use backon::{ExponentialBuilder, Retryable};
use futures::StreamExt;
use serde_json::Value;

use super::ask::is_retryable;

#[derive(Default)]
pub(crate) struct StreamedCompletion {
    pub content: Option<String>,
    pub tool_calls: Vec<ChatCompletionMessageToolCalls>,
    pub usage: Option<CompletionUsage>,
    pub reasoning: String,
}

#[derive(Debug)]
pub struct OutputLimitReached;

impl std::fmt::Display for OutputLimitReached {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("模型输出达到长度上限，回复或操作未完成")
    }
}

impl std::error::Error for OutputLimitReached {}

#[derive(Debug, thiserror::Error)]
#[error("模型连接中断，未收到完整的流式回复")]
pub struct StreamInterrupted;

pub(crate) async fn stream_completion(
    client: &async_openai::Client<async_openai::config::OpenAIConfig>,
    request: Value,
    mut on_text: impl FnMut(&str),
    mut on_reasoning: impl FnMut(),
    mut on_preparing_tool: impl FnMut(),
    mut on_file_write_payload: impl FnMut(),
    mut on_retry: impl FnMut(),
) -> anyhow::Result<StreamedCompletion> {
    for attempt in 0..2 {
        let result = stream_once(
            client,
            &request,
            &mut on_text,
            &mut on_reasoning,
            &mut on_preparing_tool,
            &mut on_file_write_payload,
        )
        .await;
        if attempt == 0
            && result
                .as_ref()
                .is_err_and(|error| error.is::<StreamInterrupted>())
        {
            on_retry();
            continue;
        }
        return result;
    }
    unreachable!()
}

async fn stream_once(
    client: &async_openai::Client<async_openai::config::OpenAIConfig>,
    request: &Value,
    mut on_text: impl FnMut(&str),
    mut on_reasoning: impl FnMut(),
    mut on_preparing_tool: impl FnMut(),
    mut on_file_write_payload: impl FnMut(),
) -> anyhow::Result<StreamedCompletion> {
    let mut stream = (|| async { client.chat().create_stream_byot::<_, Value>(request).await })
        .retry(ExponentialBuilder::default().with_max_times(3))
        .when(is_retryable)
        .await?;
    let mut completion = StreamedCompletion::default();
    let mut calls = BTreeMap::new();
    let mut finish = None;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Err(OpenAIError::StreamError(error))
                if matches!(*error, StreamError::EventStream(_)) =>
            {
                if finish.is_some() {
                    break;
                }
                return Err(StreamInterrupted.into());
            }
            chunk => chunk?,
        };
        if let Some(usage) = chunk.get("usage").filter(|usage| !usage.is_null()) {
            completion.usage = Some(serde_json::from_value(usage.clone())?);
        }
        if let Some(choice) = chunk["choices"].as_array().and_then(|choices| {
            choices
                .iter()
                .find(|choice| choice["index"].as_u64() == Some(0))
        }) {
            if let Some(reasoning) = choice["delta"]["reasoning_content"]
                .as_str()
                .filter(|part| !part.is_empty())
            {
                if completion.reasoning.is_empty() {
                    on_reasoning();
                }
                completion.reasoning.push_str(reasoning);
            }
            let choice: ChatChoiceStream = serde_json::from_value(choice.clone())?;
            if calls.is_empty()
                && choice
                    .delta
                    .tool_calls
                    .as_ref()
                    .is_some_and(|calls| !calls.is_empty())
            {
                on_preparing_tool();
            }
            if let Some(text) = &choice.delta.content
                && !text.is_empty()
            {
                on_text(text);
            }
            if has_file_write_payload(&choice, &calls) {
                on_file_write_payload();
            }
            if let Some(reason) = accumulate(choice, &mut completion.content, &mut calls) {
                finish = Some(reason);
            }
        }
    }
    anyhow::ensure!(finish.is_some(), StreamInterrupted);
    validate_finish(finish, !calls.is_empty())?;
    for call in calls.into_values() {
        anyhow::ensure!(
            !call.id.is_empty() && !call.function.name.is_empty(),
            "missing streamed tool name or ID"
        );
        completion
            .tool_calls
            .push(ChatCompletionMessageToolCalls::Function(call));
    }
    Ok(completion)
}

pub(crate) fn validate_finish(finish: Option<FinishReason>, has_calls: bool) -> anyhow::Result<()> {
    match (finish, has_calls) {
        (Some(FinishReason::Stop), false) | (Some(FinishReason::ToolCalls), true) => Ok(()),
        (Some(FinishReason::Length), _) => Err(OutputLimitReached.into()),
        (Some(FinishReason::ContentFilter), _) => anyhow::bail!("模型服务中止了回复"),
        _ => anyhow::bail!("模型回复未正常结束或工具调用不完整"),
    }
}

pub(crate) fn request_body(
    request: CreateChatCompletionRequest,
    stream: bool,
    effort: Option<&str>,
    reasoning: Option<&Value>,
) -> anyhow::Result<Value> {
    let mut body = serde_json::to_value(request)?;
    body["stream"] = Value::Bool(stream);
    if let Some(effort) = effort {
        body["reasoning_effort"] = Value::String(effort.into());
    }
    if effort != Some("none")
        && body.get("tools").is_some()
        && let Some(messages) = body["messages"].as_array_mut()
    {
        for message in messages {
            let first_call = message["tool_calls"]
                .as_array()
                .and_then(|calls| calls.first());
            if let Some(id) = first_call.and_then(|call| call["id"].as_str()) {
                if let Some(value) = reasoning.and_then(|values| values.get(id)) {
                    message["reasoning_content"] = value.clone();
                } else if effort.is_some() {
                    message["reasoning_content"] = Value::String(String::new());
                }
            }
        }
    }
    Ok(body)
}

fn accumulate(
    choice: ChatChoiceStream,
    content: &mut Option<String>,
    calls: &mut BTreeMap<u32, ChatCompletionMessageToolCall>,
) -> Option<FinishReason> {
    if let Some(text) = choice.delta.content {
        content.get_or_insert_with(String::new).push_str(&text);
    }
    for chunk in choice.delta.tool_calls.into_iter().flatten() {
        let call = calls.entry(chunk.index).or_default();
        if let Some(id) = chunk.id {
            call.id = id;
        }
        if let Some(function) = chunk.function {
            if let Some(name) = function.name {
                call.function.name.push_str(&name);
            }
            if let Some(arguments) = function.arguments {
                call.function.arguments.push_str(&arguments);
            }
        }
    }
    choice.finish_reason
}

fn has_file_write_payload(
    choice: &ChatChoiceStream,
    calls: &BTreeMap<u32, ChatCompletionMessageToolCall>,
) -> bool {
    choice.delta.tool_calls.iter().flatten().any(|chunk| {
        let Some(function) = &chunk.function else {
            return false;
        };
        function
            .arguments
            .as_ref()
            .is_some_and(|delta| !delta.is_empty())
            && (function.name.as_deref() == Some("write_file")
                || calls
                    .get(&chunk.index)
                    .is_some_and(|call| call.function.name == "write_file"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn streamed_calls_are_assembled_in_index_order() -> anyhow::Result<()> {
        let mut content = None;
        let mut calls = BTreeMap::new();
        let a = serde_json::from_value(json!({
            "index":0,
            "delta":{"content":"一","tool_calls":[
                {"index":1,"id":"two","function":{"name":"tool_b","arguments":"{\"n\":"}},
                {"index":0,"id":"one","function":{"name":"tool_a","arguments":"{"}}
            ]}
        }))?;
        assert_eq!(accumulate(a, &mut content, &mut calls), None);
        let b = serde_json::from_value(json!({
            "index":0,"finish_reason":"tool_calls",
            "delta":{"content":"二","tool_calls":[{"index":0,"function":{"arguments":"}"}},{"index":1,"function":{"arguments":"2}"}}]}
        }))?;
        assert_eq!(
            accumulate(b, &mut content, &mut calls),
            Some(FinishReason::ToolCalls)
        );
        assert_eq!(content.as_deref(), Some("一二"));
        assert_eq!(calls[&0].id, "one");
        assert_eq!(calls[&0].function.arguments, "{}");
        assert_eq!(calls[&1].function.arguments, "{\"n\":2}");
        Ok(())
    }

    #[test]
    fn only_write_file_argument_chunks_report_file_payload() -> anyhow::Result<()> {
        let choice =
            |delta| serde_json::from_value::<ChatChoiceStream>(json!({"index":0,"delta":delta}));
        let initial = choice(json!({"tool_calls":[
            {"index":0,"id":"write","function":{"name":"write_file","arguments":""}},
            {"index":1,"id":"bash","function":{"name":"bash_tool","arguments":"{"}}
        ]}))?;
        let mut calls = BTreeMap::new();
        assert!(!has_file_write_payload(&initial, &calls));
        accumulate(initial, &mut None, &mut calls);
        let payload = choice(json!({"tool_calls":[{"index":0,"function":{"arguments":"{"}}]}))?;
        assert!(has_file_write_payload(&payload, &calls));
        assert!(!has_file_write_payload(
            &choice(json!({"content":"Hello"}))?,
            &calls
        ));
        Ok(())
    }
}
