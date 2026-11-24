//! 发出独立的结构化模型请求，利用 Rust 类型生成 schema，再解析服务返回的 JSON。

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
    let client = super::client();

    // 根据目标 Rust 类型生成字段约束，再把约束附到提示词里。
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

    // 由 Serde 按目标类型解析，字段缺失或类型不符时在这里返回错误。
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
