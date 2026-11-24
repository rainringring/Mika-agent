//! 调用模型服务生成文本向量，并提供用于本地词法排序的确定性向量实现。

use anyhow::Ok;
use async_openai::types::embeddings::{CreateEmbeddingRequestArgs, EmbeddingInput};

pub async fn embed_texts(texts: &[String], model: &str) -> anyhow::Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    let client = crate::llm::client();
    let request = CreateEmbeddingRequestArgs::default()
        .model(model)
        .input(EmbeddingInput::StringArray(texts.to_vec()))
        .build()?;

    let response = client.embeddings().create(request).await?;

    let mut data = response.data;
    data.sort_by_key(|embedding| embedding.index);

    Ok(data
        .into_iter()
        .map(|embedding| embedding.embedding)
        .collect())
}

pub async fn embed_text(text: &str, model: &str) -> anyhow::Result<Vec<f32>> {
    let owned = [text.to_string()];
    let mut vectors = embed_texts(&owned, model).await?;
    vectors
        .pop()
        .ok_or_else(|| anyhow::anyhow!("embedding API returned no vectors"))
}

/// Deterministic lexical ranking without a model endpoint.
pub(crate) fn local_embedding(text: &str) -> Vec<f32> {
    let chars: Vec<char> = text
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut vector = vec![0.0; 2048];
    for pair in chars.windows(2) {
        let index = ((pair[0] as usize).wrapping_mul(16777619) ^ pair[1] as usize) % vector.len();
        vector[index] += 1.0;
    }
    vector
}
