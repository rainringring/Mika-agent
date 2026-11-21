use anyhow::Context;
use async_openai::{
    error::OpenAIError,
    types::chat::{
        ChatCompletionRequestMessage, ChatCompletionRequestUserMessageArgs,
        CreateChatCompletionRequestArgs, ResponseFormat,
    },
};
use backon::{ExponentialBuilder, Retryable};
use serde::de::DeserializeOwned;

pub async fn ask<T>(model: &str, prompt: &str) -> anyhow::Result<T>
where
    T: schemars::JsonSchema + DeserializeOwned,
{
    let client = async_openai::Client::new();

    let schema = serde_json::to_value(schemars::schema_for!(T))?;

    let messages: Vec<ChatCompletionRequestMessage> = vec![
        ChatCompletionRequestUserMessageArgs::default()
            .content(format!(
                "{prompt}\nReturn one JSON object matching this JSON schema: {schema}"
            ))
            .build()?
            .into(),
    ];

    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(messages)
        .response_format(ResponseFormat::JsonObject)
        .max_tokens(8192u32)
        .build()?;

    let response = (|| async { client.chat().create(request.clone()).await })
        .retry(ExponentialBuilder::default().with_max_times(3))
        .when(is_retryable)
        .await
        .context("LLM request failed")?;

    let message = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("LLM returned no choices"))?
        .message;

    if let Some(refusal) = message.refusal {
        return Err(anyhow::anyhow!("LLM refused to answer: {refusal}"));
    }

    let content = message
        .content
        .ok_or_else(|| anyhow::anyhow!("LLM returned empty content"))?;

    serde_json::from_str(&content).with_context(|| format!("failed to parse LLM output: {content}"))
}

pub(super) fn is_retryable(e: &OpenAIError) -> bool {
    match e {
        OpenAIError::Reqwest(_) => true,
        OpenAIError::ApiError(api) => {
            api.status_code.is_server_error() || matches!(api.status_code.as_u16(), 408 | 429)
        }
        _ => false,
    }
}
