use std::sync::Mutex;

use anyhow::Result;
use rusqlite::Connection;

use crate::{knowledge_base::search::cosine_similarity, memory::task_memory::TaskMemory};

pub struct TaskMemoryStore {
    conn: Mutex<Connection>,
}

impl TaskMemoryStore {
    pub fn open(path: &str) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS task_memories (
                id TEXT PRIMARY KEY,
                task_summary TEXT NOT NULL,
                approach TEXT NOT NULL,
                final_answer TEXT NOT NULL,
                is_correct INTEGER NOT NULL,
                error_analysis TEXT,
                embedding_text TEXT NOT NULL,
                embedding TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )?;
        Ok(())
    }

    pub fn add(&self, id: &str, memory: &TaskMemory, embedding: &[f32]) -> anyhow::Result<()> {
        let embedding_json = serde_json::to_string(embedding)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("task memory store mutex poisoned"))?;
        conn.execute("INSERT INTO task_memories
         (id, task_summary, approach, final_answer, is_correct, error_analysis, embedding_text, embedding, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)", rusqlite::params![id, memory.task_summary, memory.approach, memory.final_answer, memory.is_correct as i64, memory.error_analysis, memory.to_embedding_text(), embedding_json, chrono::Utc::now().timestamp(),],)?;

        Ok(())
    }

    pub fn query(
        &self,
        query_embedding: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<(f32, TaskMemory)>> {
        if top_k == 0 {
            return Ok(Vec::new());
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("task memory store mutex poisoned"))?;

        let mut stmt = conn.prepare("SELECT task_summary, approach, final_answer, is_correct, error_analysis, embedding FROM task_memories",)?;

        let raw_rows: Vec<(TaskMemory, String)> = stmt
            .query_map([], |row| {
                let is_correct: i64 = row.get(3)?;
                Ok((
                    TaskMemory {
                        task_summary: row.get(0)?,
                        approach: row.get(1)?,
                        final_answer: row.get(2)?,
                        is_correct: is_correct != 0,
                        error_analysis: row.get(4)?,
                    },
                    row.get::<_, String>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let rows: Vec<(TaskMemory, Vec<f32>)> = raw_rows
            .into_iter()
            .filter_map(|(mem, embedding_json)| {
                match serde_json::from_str::<Vec<f32>>(&embedding_json) {
                    Ok(embedding) => Some((mem, embedding)),
                    Err(e) => {
                        tracing::warn!("skipped memory with corrupt embedding: {e}");
                        None
                    }
                }
            })
            .collect();

        let mut scored: Vec<(f32, TaskMemory)> = rows
            .into_iter()
            .filter(|(_, emb)| !emb.is_empty() && emb.len() == query_embedding.len())
            .map(|(mem, emb)| (cosine_similarity(query_embedding, &emb), mem))
            .collect();

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored.truncate(top_k);
        Ok(scored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persists_and_ranks_memories_after_reopening() {
        let path =
            std::env::temp_dir().join(format!("agent-memory-{}.sqlite", uuid::Uuid::new_v4()));
        let filename = path.to_str().unwrap();
        let memory = |summary: &str| TaskMemory {
            task_summary: summary.into(),
            approach: "method".into(),
            final_answer: "answer".into(),
            is_correct: true,
            error_analysis: None,
        };
        {
            let store = TaskMemoryStore::open(filename).unwrap();
            store.add("a", &memory("first"), &[1.0, 0.0]).unwrap();
            store.add("b", &memory("second"), &[0.0, 1.0]).unwrap();
        }
        {
            let store = TaskMemoryStore::open(filename).unwrap();
            let found = store.query(&[0.0, 1.0], 1).unwrap();
            assert_eq!(found[0].1.task_summary, "second");
            assert!(store.query(&[1.0, 0.0], 0).unwrap().is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }
}
