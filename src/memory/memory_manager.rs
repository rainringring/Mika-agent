use crate::{
    agent::{ContentItem, Event},
    knowledge_base::embed::embed_text,
    llm::ask::ask,
    memory::{
        prompt::{DUPLICATE_CHECK_PROMPT, TASK_MEMORY_EXTRACTION_PROMPT},
        store::TaskMemoryStore,
        task_memory::{DuplicateCheckResult, TaskMemory},
    },
};

const DUPLICATE_CANDIDATE_THRESHOLD: f32 = 0.8;
const SEARCH_MIN_SIMILARITY: f32 = 0.5;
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
        let embedding = embed_text(&memory.to_embedding_text(), &self.embedding_model)
            .await
            .map_err(|err| anyhow::anyhow!("memory embedding failed: {err:#}"))?;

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
        self.store.add(&memory_id, &memory, &embedding)?;
        Ok(Some(memory_id))
    }

    pub async fn search(&self, query: &str, top_k: usize) -> anyhow::Result<Vec<TaskMemory>> {
        let embeddings = embed_text(query, &self.embedding_model).await?;
        Ok(self
            .store
            .query(&embeddings, top_k)?
            .into_iter()
            .filter(|(score, _)| *score >= SEARCH_MIN_SIMILARITY)
            .map(|(_, mem)| mem)
            .collect())
    }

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
                        lines.push(format!("[Tool Call]: {}({})", tc.name, tc.arguments));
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
