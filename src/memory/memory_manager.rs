//! 将执行事件整理为长期记忆，负责结构化提取、去重、索引和相似记录查询。

use crate::{
    agent::{ContentItem, Event},
    knowledge_base::embed::{embed_text, local_embedding},
    llm::ask::ask,
    memory::{
        prompt::{DUPLICATE_CHECK_PROMPT, TASK_MEMORY_EXTRACTION_PROMPT},
        store::TaskMemoryStore,
        task_memory::{DuplicateCheckResult, TaskMemory},
    },
};

const DUPLICATE_CANDIDATE_THRESHOLD: f32 = 0.8;
const SEARCH_MIN_SIMILARITY: f32 = 0.5;
const LOCAL_SEARCH_MIN_SIMILARITY: f32 = 0.2;
const DUPLICATE_CHECK_TOP_K: usize = 3;
const TOOL_RESULT_PREVIEW_CHARS: usize = 500;

pub struct TaskMemoryManager {
    store: TaskMemoryStore,
    chat_model: String,
    embedding_model: String,
}

impl TaskMemoryManager {
    pub fn new(
        db_path: &str,
        chat_model: impl Into<String>,
        embedding_model: impl Into<String>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            store: TaskMemoryStore::open(db_path)?,
            chat_model: chat_model.into(),
            embedding_model: embedding_model.into(),
        })
    }

    pub async fn save(&self, events: &[Event]) -> anyhow::Result<Option<String>> {
        let execution_history = Self::format_execution_history(events);

        let memory = self
            .extract_memory(&execution_history)
            .await
            .map_err(|err| anyhow::anyhow!("memory extraction failed: {err:#}"))?;
        let indexed_text = if self.embedding_model == "local" {
            lexical_index_text(events, &memory)
        } else {
            memory.to_embedding_text()
        };
        let embedding = self
            .embedding(&indexed_text)
            .await
            .map_err(|err| anyhow::anyhow!("memory embedding failed: {err:#}"))?;

        // 先按向量相似度筛出潜在重复项，再交给模型判断这些记录是否描述同一经验。
        let candidates: Vec<TaskMemory> = self
            .store
            .query(&embedding, DUPLICATE_CHECK_TOP_K)?
            .into_iter()
            .filter(|(score, _)| *score >= DUPLICATE_CANDIDATE_THRESHOLD)
            .map(|(_, mem)| mem)
            .collect();

        if !candidates.is_empty() && self.is_duplicate(&memory, &candidates).await {
            return Ok(None);
        }

        let memory_id = uuid::Uuid::new_v4().to_string();
        self.store
            .add_indexed(&memory_id, &memory, &indexed_text, &embedding)?;
        Ok(Some(memory_id))
    }

    pub async fn search(&self, query: &str, top_k: usize) -> anyhow::Result<Vec<TaskMemory>> {
        let embeddings = self.embedding(query).await?;
        let threshold = if self.embedding_model == "local" {
            LOCAL_SEARCH_MIN_SIMILARITY
        } else {
            SEARCH_MIN_SIMILARITY
        };
        Ok(self
            .store
            .query(&embeddings, top_k)?
            .into_iter()
            .filter(|(score, _)| *score >= threshold)
            .map(|(_, mem)| mem)
            .collect())
    }

    async fn embedding(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        if self.embedding_model == "local" {
            return Ok(local_embedding(text));
        }
        embed_text(text, &self.embedding_model).await
    }

    // 由模型从这些事件抽取结构化 TaskMemory，后续去重和索引再使用返回的字段。
    async fn extract_memory(&self, execution_history: &str) -> anyhow::Result<TaskMemory> {
        let prompt =
            TASK_MEMORY_EXTRACTION_PROMPT.replace("{execution_history}", execution_history);
        ask::<TaskMemory>(&self.chat_model, &prompt).await
    }

    async fn is_duplicate(&self, new_memory: &TaskMemory, existing: &[TaskMemory]) -> bool {
        let existing_text = existing
            .iter()
            .map(Self::render_for_dedup)
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = DUPLICATE_CHECK_PROMPT
            .replace("{existing_memories}", &existing_text)
            .replace("{new_memory}", &Self::render_for_dedup(new_memory));

        match ask::<DuplicateCheckResult>(&self.chat_model, &prompt).await {
            Ok(result) => result.is_duplicate(),
            Err(err) => {
                tracing::warn!("duplicate check failed, proceeding to store: {err}");
                false
            }
        }
    }

    fn render_for_dedup(mem: &TaskMemory) -> String {
        format!(
            "task_summary: {}, approach: {}, final_answer: {}, is_correct: {}",
            mem.task_summary, mem.approach, mem.final_answer, mem.is_correct
        )
    }

    fn format_execution_history(events: &[Event]) -> String {
        let mut lines = Vec::new();
        for event in events {
            for item in &event.content {
                match item {
                    ContentItem::Message { role, content } => {
                        lines.push(format!("[{}]: {}", role, content));
                    }
                    ContentItem::ToolCall(tc) => {
                        let args = if tc.name == "write_file" {
                            tc.arguments["file_path"].to_string()
                        } else {
                            tc.arguments
                                .to_string()
                                .chars()
                                .take(TOOL_RESULT_PREVIEW_CHARS)
                                .collect()
                        };
                        lines.push(format!("[Tool Call]: {}({args})", tc.name));
                    }
                    ContentItem::ToolResult { name, content, .. } => {
                        let preview: String =
                            content.chars().take(TOOL_RESULT_PREVIEW_CHARS).collect();
                        lines.push(format!("[Tool Result]: {} > {preview}", name));
                    }
                }
            }
        }
        lines.join("\n")
    }
}

fn lexical_index_text(events: &[Event], memory: &TaskMemory) -> String {
    let original = events
        .iter()
        .rev()
        .flat_map(|e| e.content.iter().rev())
        .find_map(|item| match item {
            ContentItem::Message { role, content } if role == "user" => Some(content.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    let preview: String = original.chars().take(350).collect();
    format!("{preview}\n{}", memory.task_summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_base::search::cosine_similarity;
    #[test]
    fn local_embeddings_are_deterministic_and_rank_related_queries() {
        let a = local_embedding("Rust agent memory");
        let b = local_embedding("Rust agent memory");
        let c = local_embedding("深海珊瑚礁");
        assert_eq!(a, b);
        assert!(cosine_similarity(&a, &b) > cosine_similarity(&a, &c));
    }

    #[tokio::test]
    async fn local_recall_finds_original_chinese_even_if_the_summary_is_translated()
    -> anyhow::Result<()> {
        let memory = TaskMemory {
            task_summary: "Remember a fictional workshop door code".into(),
            approach: "Acknowledge the supplied code".into(),
            final_answer: "SYNTH-6842".into(),
            is_correct: true,
            error_analysis: None,
        };
        let original = Event::new(
            "run",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content:
                    "这是一项合成测试。请记住工作区 QA 项目门牌口令是 SYNTH-6842。只简短确认。"
                        .into(),
            }],
        );
        let manager = TaskMemoryManager::new(":memory:", "unused", "local")?;
        let indexed = lexical_index_text(&[original], &memory);
        manager
            .store
            .add_indexed("fixture", &memory, &indexed, &local_embedding(&indexed))?;
        let results = manager.search("工作区 QA 项目门牌口令是什么？", 3).await?;
        assert_eq!(results[0].final_answer, memory.final_answer);
        assert!(manager.search("深海珊瑚的繁殖周期", 3).await?.is_empty());
        Ok(())
    }
}
