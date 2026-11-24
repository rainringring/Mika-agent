//! 定义可通过宿主桥接调用的维基百科修订查询，并整理请求参数和响应。

use serde_json::{Value, json};

use crate::sandbox::bridge::SandboxTool;
use async_trait::async_trait;

fn default_limit() -> u32 {
    10
}

fn default_language() -> String {
    "en".to_string()
}

fn default_output() -> String {
    "full".to_string()
}

#[derive(Debug, serde::Deserialize)]
pub struct WikiArgs {
    title: String,
    before_date: String,
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default = "default_language")]
    language: String,
    #[serde(default = "default_output")]
    output: String,
}

pub fn validate_language(lang: &str) -> Result<(), String> {
    let ok = !lang.is_empty()
        && lang.len() <= 12
        && lang.chars().all(|c| c.is_ascii_lowercase() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!("invalid language code: {lang:?}"))
    }
}

pub fn query_params(a: &WikiArgs) -> Vec<(&'static str, String)> {
    vec![
        ("action", "query".to_string()),
        ("titles", a.title.clone()),
        ("prop", "revisions".to_string()),
        ("rvprop", "ids|timestamp|user|content".to_string()),
        ("rvslots", "main".to_string()),
        ("rvlimit", a.limit.to_string()),
        ("rvstart", a.before_date.clone()),
        ("rvdir", "older".to_string()),
        ("format", "json".to_string()),
        ("formatversion", "2".to_string()),
    ]
}

pub struct WikipediaRevisions {
    client: reqwest::Client,
}

impl WikipediaRevisions {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent("study-agent/0.1 (wikipedia revisions sandbox tool)")
            .build()
            .expect("reqwest client");
        Self { client }
    }
}

impl Default for WikipediaRevisions {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SandboxTool for WikipediaRevisions {
    fn name(&self) -> &str {
        "get_wikipedia_revisions"
    }

    fn definition(&self) -> Value {
        json!({
            "name": "get_wikipedia_revisions",
            "description": "Fetch revisions of a Wikipedia page from before a given ISO-8601 timestamp. Returns a list of revision objects, or a list of page texts when output='content'.",
            "parameters": {
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "before_date": {"type": "string", "description": "e.g. 2023-07-01T00:00:00Z"},
                    "limit": {"type": "integer", "default": 10},
                    "language": {"type": "string", "default": "en"},
                    "output": {"type": "string", "enum": ["full", "content"], "default": "full"}
                },
                "required": ["title", "before_date"]
            }
        })
    }

    async fn call(&self, args: Value) -> Result<Value, String> {
        let a: WikiArgs =
            serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
        validate_language(&a.language)?;
        let url = format!("https://{}.wikipedia.org/w/api.php", a.language);
        let resp: Value = self
            .client
            .get(url)
            .query(&query_params(&a))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;

        let revisions = resp["query"]["pages"][0]["revisions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if a.output == "content" {
            Ok(Value::Array(
                revisions
                    .iter()
                    .map(|r| r["slots"]["main"]["content"].clone())
                    .collect(),
            ))
        } else {
            Ok(Value::Array(revisions))
        }
    }
}
