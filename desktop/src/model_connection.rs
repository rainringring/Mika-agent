//! 支持从设置页配置模型。API 密钥由 Windows 当前用户的 DPAPI 加密。

use mika::{
    constant::DEEPSEEK_FLASH_4_1,
    llm::{ModelApi, verify_model_connection},
};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com/v1";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StoredModelConnection {
    pub base_url: String,
    pub model: String,
    encrypted_key: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum ModelConnectionChange {
    Save {
        base_url: String,
        model: String,
        api_key: String,
    },
    UseEnvironment,
}

#[derive(Serialize)]
pub(crate) struct ModelConnectionView {
    pub base_url: String,
    pub model: String,
    pub saved: bool,
}

impl ModelConnectionChange {
    pub fn apply(
        self,
        previous: Option<&StoredModelConnection>,
    ) -> Result<Option<StoredModelConnection>, String> {
        let Self::Save {
            base_url,
            model,
            api_key,
        } = self
        else {
            return Ok(None);
        };
        let api_key = zeroize::Zeroizing::new(api_key);
        let base_url = normalize_base_url(&base_url)?;
        let model = model.trim();
        if model.is_empty() {
            return Err("请填写模型名称。".into());
        }
        if model.len() > 200 || model.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("请输入有效的模型名称。".into());
        }
        let key = api_key.trim();
        let encrypted_key = if key.is_empty() {
            let existing = previous
                .filter(|saved| saved.base_url == base_url && saved.credentials_ready())
                .ok_or("首次配置或更换 API 地址时，请输入 API 密钥。")?;
            existing.encrypted_key.clone()
        } else {
            validate_key(key)?;
            protect_key(key.as_bytes(), &base_url, false)
                .map_err(|_| "Windows 无法加密 API 密钥，请检查当前用户配置。")?
        };
        Ok(Some(StoredModelConnection {
            base_url,
            model: model.to_owned(),
            encrypted_key,
        }))
    }
}

impl StoredModelConnection {
    fn key(&self) -> anyhow::Result<zeroize::Zeroizing<String>> {
        let bytes =
            zeroize::Zeroizing::new(protect_key(&self.encrypted_key, &self.base_url, true)?);
        let key = std::str::from_utf8(&bytes)?;
        validate_key(key).map_err(anyhow::Error::msg)?;
        Ok(zeroize::Zeroizing::new(key.to_owned()))
    }

    pub fn credentials_ready(&self) -> bool {
        self.key().is_ok()
    }

    pub async fn verify(&self) -> Result<(), String> {
        let key = self.key().map_err(|_| "无法读取 API 密钥，请重新输入。")?;
        verify_model_connection(&self.base_url, &key, &self.model).await
    }

    pub fn client(&self) -> Result<ModelApi, String> {
        let key = self
            .key()
            .map_err(|_| "无法读取已保存的密钥，请在设置中重新输入。")?;
        ModelApi::new(&self.base_url, key.to_string())
            .map_err(|_| "无法初始化模型连接，请检查系统网络配置。".into())
    }
}

impl ModelConnectionView {
    pub fn from_saved(saved: Option<&StoredModelConnection>) -> Self {
        Self {
            base_url: saved
                .map(|saved| saved.base_url.clone())
                .unwrap_or_else(|| {
                    std::env::var("OPENAI_BASE_URL")
                        .ok()
                        .and_then(|url| normalize_base_url(&url).ok())
                        .unwrap_or_else(|| DEEPSEEK_BASE_URL.to_owned())
                }),
            model: model_name(saved),
            saved: saved.is_some(),
        }
    }
}

pub(crate) fn model_name(saved: Option<&StoredModelConnection>) -> String {
    saved.map(|saved| saved.model.clone()).unwrap_or_else(|| {
        std::env::var("AGENT_MODEL").unwrap_or_else(|_| DEEPSEEK_FLASH_4_1.into())
    })
}

fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 4096 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("API 密钥格式有误，请贴入服务商提供的完整密钥。".into());
    }
    Ok(())
}

fn normalize_base_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("请填写 API 基础地址。".into());
    }
    if raw.len() > 2048 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("API 地址格式有误。".into());
    }
    let url = Url::parse(raw).map_err(|_| "请输入有效的 API 基础地址。")?;
    let local = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if url.host().is_none() || (url.scheme() != "https" && !(url.scheme() == "http" && local)) {
        return Err("API 地址需使用 HTTPS。本机回环地址可以使用 HTTP。".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("请填写基础地址，移除地址中包含的账号、参数或片段。".into());
    }
    let base = url.as_str().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        return Err("请填写 API 基础地址，例如 https://api.deepseek.com/v1。".into());
    }
    Ok(base.to_owned())
}

#[cfg(windows)]
fn protect_key(input: &[u8], base_url: &str, decrypt: bool) -> anyhow::Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    use zeroize::Zeroize;

    let input = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into()?,
        pbData: input.as_ptr().cast_mut(),
    };
    // 将密钥与批准使用的 API 地址绑定。地址被修改后，原密文无法直接使用。
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: base_url.len().try_into()?,
        pbData: base_url.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // 两个输入缓冲区在 FFI 调用期间有效，DPAPI 返回的缓冲区由 LocalFree 释放。
    unsafe {
        let success = if decrypt {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if success == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        anyhow::ensure!(
            !output.pbData.is_null(),
            "Windows returned an empty credential buffer"
        );
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let copy = bytes.to_vec();
        if decrypt {
            bytes.zeroize();
        }
        LocalFree(output.pbData.cast());
        Ok(copy)
    }
}

#[cfg(not(windows))]
fn protect_key(_: &[u8], _: &str, _: bool) -> anyhow::Result<Vec<u8>> {
    anyhow::bail!("Windows credential protection is unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_and_key_validation_prevent_unsafe_configuration() {
        assert_eq!(
            normalize_base_url(" https://api.deepseek.com/v1/ ").unwrap(),
            "https://api.deepseek.com/v1"
        );
        assert!(normalize_base_url("http://[::1]:9000/v1").is_ok());
        for bad in [
            "http://example.com/v1",
            "https://user:pass@example.com/v1",
            "https://example.com/v1?key=secret",
            "https://example.com/v1#fragment",
            "https://example.com/v1/chat/completions",
            "file:///tmp/service",
        ] {
            assert!(normalize_base_url(bad).is_err());
        }
        assert!(validate_key("test\r\nvalue").is_err());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn saved_configuration_drives_the_streaming_agent() -> anyhow::Result<()> {
        use crate::storage::{Settings, Store};
        use mika::{
            agent::{context::TurnObserver, model::Agent},
            multi_agent::{NamedAgent, runner::WorkflowRunner},
            tool::ToolBox,
        };
        use serde_json::{Value, json};
        use std::{sync::Arc, time::Duration};
        use tokio::{
            io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
        };

        const KEY: &str = "test-only-key";
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}/v1", listener.local_addr()?);
        let change = |base_url: String, model: &str, key: &str| ModelConnectionChange::Save {
            base_url,
            model: model.to_owned(),
            api_key: key.to_owned(),
        };
        let save = |result: Result<Option<StoredModelConnection>, String>| {
            result.map_err(anyhow::Error::msg).map(Option::unwrap)
        };

        let saved = save(change(base_url.clone(), "first-model", KEY).apply(None))?;
        let saved = save(change(base_url.clone(), "updated-model", "").apply(Some(&saved)))?;
        assert!(
            change("https://other.example/v1".into(), "test", "")
                .apply(Some(&saved))
                .is_err()
        );
        let mut tampered = saved.clone();
        tampered.base_url.push_str("/changed");
        assert!(!tampered.credentials_ready());

        let directory = tempfile::tempdir()?;
        let settings = Settings {
            model_connection: Some(saved),
            ..Settings::default()
        };
        Store::open(directory.path().to_owned())?.save_settings(&settings)?;
        let loaded = Store::open(directory.path().to_owned())?.settings()?;
        let saved = loaded.model_connection.unwrap();
        let view = serde_json::to_value(ModelConnectionView::from_saved(Some(&saved)))?;
        assert_eq!(
            view,
            json!({"base_url": base_url, "model": "updated-model", "saved": true})
        );
        assert!(!serde_json::to_string(&settings)?.contains(KEY));

        let server = async {
            let (socket, _) = listener.accept().await?;
            let mut reader = BufReader::new(socket);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).await?;
            assert!(request_line.starts_with("POST /v1/chat/completions "));
            let mut authorized = false;
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.trim_end().split_once(':') {
                    if name.eq_ignore_ascii_case("authorization") {
                        authorized = value.trim() == format!("Bearer {KEY}");
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse()?;
                    }
                }
            }
            assert!(authorized);
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).await?;
            let request: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(request["model"], "updated-model");
            assert_eq!(request["stream"], true);
            let chunk = json!({"choices": [{
                "index": 0, "delta": {"content": "设置生效"}, "finish_reason": "stop"
            }]});
            let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(response.as_bytes()).await?;
            Ok::<(), anyhow::Error>(())
        };
        let agent = Agent::new(&saved.model, None::<String>, Arc::new(ToolBox::new()));
        let runner = WorkflowRunner::new(Arc::new(NamedAgent::new("test", agent)));
        let operation = saved
            .client()
            .map_err(anyhow::Error::msg)?
            .scope(runner.run_observed(
                "test",
                Some("ping"),
                None,
                Some(TurnObserver::new(|_| {})),
            ));
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(operation, server)
        })
        .await??
        .0;
        assert_eq!(result.output.as_deref(), Some("设置生效"));
        assert!(
            ModelConnectionChange::UseEnvironment
                .apply(Some(&saved))
                .unwrap()
                .is_none()
        );
        Ok(())
    }
}
