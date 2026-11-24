//! 组织模型请求、结构化解析、流式接收与并发限制等模型访问模块。

pub mod ask;
pub mod llm_request;
pub mod semaphore;
pub mod stream;

use async_openai::{Client, config::OpenAIConfig};
use std::future::Future;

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
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self(Client::build(http, config)))
    }

    pub async fn scope<F: Future>(self, operation: F) -> F::Output {
        MODEL_CLIENT.scope(self.0, operation).await
    }
}

pub(crate) fn client() -> Client<OpenAIConfig> {
    MODEL_CLIENT
        .try_with(Clone::clone)
        .unwrap_or_else(|_| Client::new())
}
