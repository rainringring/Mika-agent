//! 处理搜索工具返回的较长内容，按搜索问题整理结果并保留来源信息。

use std::collections::HashSet;

use serde_json::Value;

use crate::{
    agent::{
        ContentItem, ExecutionContext, ToolResultStatus, callback::AfterToolCallback,
        event::ToolCall,
    },
    search::{chunking::fixed_length_chunking, vector_search::rank_texts},
    tool::web_search::execute::{SearchResult, WebSearchOutput},
};

const COMPRESS_THRESHOLD: usize = 2000;
const CHUNK_SIZE: usize = 500;
const CHUNK_OVERLAP: usize = 50;
const TOP_K: usize = 3;

#[derive(Default)]
pub struct SearchCompressorCallback {
    embedding_model: Option<String>,
}

impl SearchCompressorCallback {
    pub fn from_env() -> Self {
        let embedding_model = std::env::var("EMBEDDING_MODEL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty() && value != "local");
        Self { embedding_model }
    }

    async fn compress(
        &self,
        query: &str,
        output: WebSearchOutput,
    ) -> anyhow::Result<Option<String>> {
        let mut passages = Vec::new();
        let mut texts = Vec::new();
        for (index, result) in output.results.iter().enumerate() {
            for chunk in fixed_length_chunking(&result.content, CHUNK_SIZE, CHUNK_OVERLAP) {
                texts.push(format!("{}\n{chunk}", result.title));
                passages.push((index, chunk));
            }
        }
        let limit = TOP_K.max(output.results.len());
        if passages.len() <= limit {
            return Ok(None);
        }
        let scores = texts.len();
        let ranked = if let Some(model) = &self.embedding_model {
            match rank_texts(query, &texts, scores, Some(model)).await {
                Ok(ranked) => ranked,
                Err(error) => {
                    tracing::warn!(
                        "Search embedding unavailable, using local relevance ranking: {error}"
                    );
                    rank_texts(query, &texts, scores, None).await?
                }
            }
        } else {
            rank_texts(query, &texts, scores, None).await?
        };
        let as_result = |index: usize| {
            let (source, passage) = &passages[index];
            let source = &output.results[*source];
            SearchResult {
                title: source.title.clone(),
                url: source.url.clone(),
                content: passage.clone(),
            }
        };
        let mut selected = Vec::with_capacity(limit);
        let mut repeats = Vec::new();
        let mut sources = HashSet::new();
        for (index, _) in ranked {
            if sources.insert(&output.results[passages[index].0].url) {
                selected.push(index);
            } else if repeats.len() < limit {
                repeats.push(index);
            }
        }
        selected.extend(
            repeats
                .into_iter()
                .take(limit.saturating_sub(selected.len())),
        );
        let results = selected.into_iter().map(as_result).collect();
        Ok(Some(serde_json::to_string(&WebSearchOutput {
            answer: output.answer,
            results,
        })?))
    }
}

#[async_trait::async_trait]
impl AfterToolCallback for SearchCompressorCallback {
    async fn call(
        &self,
        context: &ExecutionContext,
        tool_call_id: &str,
        tool_name: &str,
        status: ToolResultStatus,
        content: &str,
    ) -> Option<(ToolResultStatus, String)> {
        if tool_name != "web_search"
            || status != ToolResultStatus::Success
            || content.len() < COMPRESS_THRESHOLD
        {
            return None;
        }
        let output = serde_json::from_str(content).ok()?;
        let query = context
            .session
            .events
            .iter()
            .flat_map(|event| &event.content)
            .find_map(|item| match item {
                ContentItem::ToolCall(ToolCall {
                    tool_call_id: id,
                    name,
                    arguments,
                }) if id == tool_call_id && name == tool_name => {
                    arguments.get("query").and_then(Value::as_str)
                }
                _ => None,
            })?;
        match self.compress(query, output).await {
            Ok(compressed) => compressed.map(|text| (status, text)),
            Err(error) => {
                tracing::warn!("Search result compression skipped: {error}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent::Event, session::model::Session};

    #[tokio::test]
    async fn local_retrieval_keeps_relevant_passages_and_source_urls() -> anyhow::Result<()> {
        let mut context = ExecutionContext::new(Session::new("search".into(), None));
        context.add_event(Event::new(
            "turn",
            "researcher",
            vec![ContentItem::ToolCall(ToolCall {
                tool_call_id: "search-id".into(),
                name: "web_search".into(),
                arguments: serde_json::json!({"query":"Rust ownership and borrowing"}),
            })],
        ));
        let output = WebSearchOutput {
            answer: None,
            results: vec![
                SearchResult {
                    title: "Coral reefs".into(),
                    url: "https://example.org/reef".into(),
                    content: "Coral reefs support marine wildlife. ".repeat(150),
                },
                SearchResult {
                    title: "Ownership and borrowing".into(),
                    url: "https://example.org/rust".into(),
                    content: "Rust ownership and borrowing apply to references.".into(),
                },
            ],
        };
        let status = ToolResultStatus::Success;
        let (_, result) = SearchCompressorCallback::default()
            .call(
                &context,
                "search-id",
                "web_search",
                status,
                &serde_json::to_string(&output)?,
            )
            .await
            .expect("long result should be reranked");
        let result: WebSearchOutput = serde_json::from_str(&result)?;
        assert_eq!(result.results.len(), TOP_K);
        assert_eq!(result.results[0].url, "https://example.org/rust");
        assert!(result.results[0].content.contains("ownership"));
        Ok(())
    }
}
