//! 比较查询与文本向量的余弦相似度，按分数保留最相关的若干文本。

use std::collections::BinaryHeap;

use crate::{
    constant::TEXT_EMBEEDDING_3_SMALL_MODEL,
    knowledge_base::embed::{embed_text, embed_texts, local_embedding},
};

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub text: String,
    pub similarity: f32,
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm_a = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        0.0
    } else {
        dot / (norm_a * norm_b)
    }
}

struct ScoredIndex {
    similarity: f32,
    index: usize,
}

impl PartialEq for ScoredIndex {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for ScoredIndex {}
impl Ord for ScoredIndex {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .similarity
            .total_cmp(&self.similarity)
            .then_with(|| self.index.cmp(&other.index))
    }
}

impl PartialOrd for ScoredIndex {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub async fn vector_search(
    query: &str,
    chunks: &[String],
    top_k: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    let ranked = rank_texts(query, chunks, top_k, Some(TEXT_EMBEEDDING_3_SMALL_MODEL)).await?;
    Ok(ranked
        .into_iter()
        .map(|(index, similarity)| SearchHit {
            text: chunks[index].clone(),
            similarity,
        })
        .collect())
}

pub(crate) async fn rank_texts(
    query: &str,
    chunks: &[String],
    top_k: usize,
    embedding_model: Option<&str>,
) -> anyhow::Result<Vec<(usize, f32)>> {
    if chunks.is_empty() || top_k == 0 {
        return Ok(Vec::new());
    }

    let (query_embedding, chunk_embeddings) = match embedding_model {
        Some(model) => (
            embed_text(query, model).await?,
            embed_texts(chunks, model).await?,
        ),
        None => (
            local_embedding(query),
            chunks.iter().map(|chunk| local_embedding(chunk)).collect(),
        ),
    };
    anyhow::ensure!(
        chunk_embeddings.len() == chunks.len(),
        "embedding result count mismatch"
    );
    anyhow::ensure!(
        chunk_embeddings
            .iter()
            .all(|embedding| embedding.len() == query_embedding.len()),
        "embedding dimension mismatch"
    );

    let mut heap: BinaryHeap<ScoredIndex> = BinaryHeap::with_capacity(top_k + 1);
    for (index, embedding) in chunk_embeddings.iter().enumerate() {
        let similarity = cosine_similarity(&query_embedding, embedding);
        heap.push(ScoredIndex { similarity, index });
        if heap.len() > top_k {
            heap.pop();
        }
    }

    let mut ranked: Vec<ScoredIndex> = heap.into_vec();
    ranked.sort();

    Ok(ranked
        .into_iter()
        .map(|scored| (scored.index, scored.similarity))
        .collect())
}
