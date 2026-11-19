use std::collections::BTreeMap;

use async_openai::types::chat::{
    ChatChoiceStream, ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
    CompletionUsage, CreateChatCompletionRequest, FinishReason,
};
use backon::{ExponentialBuilder, Retryable};
use futures::StreamExt;

#[derive(Default)]
pub(crate) struct StreamedCompletion {
    pub content: Option<String>,
    pub tool_calls: Vec<ChatCompletionMessageToolCalls>,
    pub usage: Option<CompletionUsage>,
}

pub(crate) async fn stream_completion(
    client: &async_openai::Client<async_openai::config::OpenAIConfig>,
    request: CreateChatCompletionRequest,
    mut on_text: impl FnMut(&str),
) -> anyhow::Result<StreamedCompletion> {
    let mut stream = (|| async { client.chat().create_stream(request.clone()).await })
        .retry(ExponentialBuilder::default().with_max_times(3))
        .await?;
    let mut completion = StreamedCompletion::default();
    let mut calls = BTreeMap::new();
    let mut finish = None;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if chunk.usage.is_some() {
            completion.usage = chunk.usage;
        }
        if let Some(choice) = chunk.choices.into_iter().find(|choice| choice.index == 0) {
            if let Some(text) = &choice.delta.content
                && !text.is_empty()
            {
                on_text(text);
            }
            if let Some(reason) = accumulate(choice, &mut completion.content, &mut calls) {
                finish = Some(reason);
            }
        }
    }
    anyhow::ensure!(
        finish.is_some(),
        "model stream ended before a finished choice"
    );
    if !calls.is_empty() {
        anyhow::ensure!(
            finish == Some(FinishReason::ToolCalls),
            "incomplete streamed tool call"
        );
    }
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
}
