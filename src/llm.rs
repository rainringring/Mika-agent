//! 组织模型请求、结构化解析、流式接收与并发限制等模型访问模块。

pub mod ask;
pub mod llm_request;
pub mod semaphore;
pub mod stream;

use async_openai::{Client, config::OpenAIConfig};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use std::{future::Future, time::Duration};

tokio::task_local! {
    static MODEL_CLIENT: Client<OpenAIConfig>;
}

/// 桌面模型配置只在当前执行链内生效，终端仍能读取原有环境配置。
pub struct ModelApi(Client<OpenAIConfig>);

impl ModelApi {
    pub fn new(base_url: &str, api_key: String) -> anyhow::Result<Self> {
        let config = OpenAIConfig::new()
            .with_api_base(base_url)
            .with_api_key(api_key)
            .with_org_id("")
            .with_project_id("");
        Ok(Self(Client::build(model_http_client()?, config)))
    }

    pub async fn scope<F: Future>(self, operation: F) -> F::Output {
        MODEL_CLIENT.scope(self.0, operation).await
    }
}

fn model_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// 检查服务是否接受密钥及所选模型，只发送固定的短请求。
pub async fn verify_model_connection(base_url: &str, key: &str, model: &str) -> Result<(), String> {
    let response = model_http_client()
        .map_err(model_transport_error)?
        .post(format!(
            "{}/chat/completions",
            base_url.trim_end_matches('/')
        ))
        .bearer_auth(key)
        .timeout(Duration::from_secs(12))
        .json(&json!({
            "model": model,
            "messages": [{"role": "user", "content": "Reply OK."}],
            "max_tokens": 32,
            "stream": false,
        }))
        .send()
        .await
        .map_err(model_transport_error)?;
    let status = response.status();
    if status.is_success() {
        let payload = model_verification_response(response).await?;
        if payload["choices"].as_array().is_some_and(|choices| {
            choices
                .iter()
                .any(|choice| choice["message"]["role"] == "assistant")
        }) {
            return Ok(());
        }
        return Err("模型服务未返回有效的 Chat Completions 响应。".into());
    }

    let reason = match status {
        StatusCode::UNAUTHORIZED => "模型服务拒绝了 API 密钥，请核对后重试。".into(),
        StatusCode::FORBIDDEN => "模型服务拒绝访问，请检查 API 密钥的权限。".into(),
        StatusCode::NOT_FOUND => "找不到聊天接口或模型，请核对 API 地址和模型名称。".into(),
        StatusCode::PAYMENT_REQUIRED | StatusCode::TOO_MANY_REQUESTS => {
            "服务限制了调用，请检查余额、配额或请求频率。".into()
        }
        status if status.is_redirection() => {
            "API 地址返回了重定向，请填写最终的 API 基础地址。".into()
        }
        status if status.is_server_error() => {
            format!("模型服务暂时异常（HTTP {}）。", status.as_u16())
        }
        status => format!(
            "服务未接受验证请求，请核对模型名和接口兼容性（HTTP {}）。",
            status.as_u16()
        ),
    };
    Err(reason)
}

async fn model_verification_response(mut response: Response) -> Result<Value, String> {
    const MAX_BYTES: usize = 64 * 1024;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(model_transport_error)? {
        if chunk.len() > MAX_BYTES - body.len() {
            return Err("模型验证响应过大。".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "模型服务未返回有效的 Chat Completions 响应。".into())
}

fn model_transport_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "连接模型服务超时，请检查网络和 API 地址。".into()
    } else {
        "无法连接模型服务，请检查网络和 API 地址。".into()
    }
}

pub(crate) fn client() -> Client<OpenAIConfig> {
    MODEL_CLIENT
        .try_with(Clone::clone)
        .unwrap_or_else(|_| Client::new())
}
