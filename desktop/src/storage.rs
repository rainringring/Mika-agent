use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use ai_agent::{
    agent::{confirmation::PendingToolCall, event::ContentItem},
    application::DesktopFeatures,
    session::model::Session,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub features: DesktopFeatures,
    pub skills_directory: Option<PathBuf>,
    pub last_workspace: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub session: Session,
    pub output: Option<String>,
    pub pending: Vec<PendingToolCall>,
    pub error: Option<String>,
    #[serde(skip)]
    pub approval_id: Option<String>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self {
            session: Session::new(Uuid::new_v4().to_string(), None),
            output: None,
            pending: Vec::new(),
            error: None,
            approval_id: None,
        }
    }
}

impl Conversation {
    fn title(&self) -> String {
        self.session
            .events
            .iter()
            .flat_map(|event| &event.content)
            .find_map(|item| match item {
                ContentItem::Message { role, content } if role == "user" => Some(
                    content
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(42)
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_else(|| "新建会话".into())
    }

    pub fn refresh_approval(&mut self) {
        self.approval_id =
            (!self.pending.is_empty() && self.error.is_none()).then(|| Uuid::new_v4().to_string());
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.pending.clear();
        self.approval_id = None;
        self.error = Some(error.into());
    }
}

#[derive(Serialize)]
pub struct SessionSummary {
    id: String,
    title: String,
    workspace: String,
    waiting: bool,
}

pub struct Store {
    pub directory: PathBuf,
}

impl Store {
    pub fn open(directory: PathBuf) -> anyhow::Result<Self> {
        fs::create_dir_all(&directory)?;
        let store = Self { directory };
        store.connection()?.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS workspaces (path TEXT PRIMARY KEY, id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS conversations (
                 id TEXT PRIMARY KEY,
                 workspace TEXT NOT NULL,
                 title TEXT NOT NULL,
                 data TEXT NOT NULL,
                 waiting INTEGER NOT NULL,
                 updated INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS conversations_workspace ON conversations(workspace, updated);"
        )?;
        Ok(store)
    }

    fn connection(&self) -> anyhow::Result<Connection> {
        let connection = Connection::open(self.directory.join("desktop.sqlite"))?;
        connection.busy_timeout(Duration::from_secs(3))?;
        Ok(connection)
    }

    pub fn settings(&self) -> anyhow::Result<Settings> {
        let connection = self.connection()?;
        let json: Option<String> = connection
            .query_row("SELECT data FROM settings WHERE id=1", [], |row| row.get(0))
            .optional()?;
        json.map(|json| serde_json::from_str(&json).map_err(Into::into))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub fn save_settings(&self, settings: &Settings) -> anyhow::Result<()> {
        self.connection()?.execute(
            "INSERT INTO settings VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            [serde_json::to_string(settings)?],
        )?;
        Ok(())
    }

    pub fn workspace_directory(&self, workspace: &Path) -> anyhow::Result<PathBuf> {
        let connection = self.connection()?;
        let workspace = path_text(workspace)?;
        connection.execute(
            "INSERT OR IGNORE INTO workspaces VALUES (?1, ?2)",
            params![workspace, Uuid::new_v4().to_string()],
        )?;
        let id: String = connection.query_row(
            "SELECT id FROM workspaces WHERE path=?1",
            [workspace],
            |row| row.get(0),
        )?;
        Ok(self
            .directory
            .join("workspaces")
            .join(Uuid::parse_str(&id)?.to_string()))
    }

    pub fn list(&self) -> anyhow::Result<Vec<SessionSummary>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id,title,workspace,waiting FROM conversations ORDER BY updated DESC,rowid DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SessionSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                workspace: row.get(2)?,
                waiting: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn get(&self, id: &str) -> anyhow::Result<Option<(PathBuf, Conversation)>> {
        let row = self
            .connection()?
            .query_row(
                "SELECT workspace,data FROM conversations WHERE id=?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        row.map(|(workspace, data)| Ok((workspace.into(), serde_json::from_str(&data)?)))
            .transpose()
    }

    pub fn latest(&self, workspace: &Path) -> anyhow::Result<Option<Conversation>> {
        let id: Option<String> = self.connection()?.query_row(
            "SELECT id FROM conversations WHERE workspace=?1 ORDER BY updated DESC,rowid DESC LIMIT 1",
            [path_text(workspace)?], |row| row.get(0)
        ).optional()?;
        Ok(match id {
            Some(id) => self.get(&id)?.map(|(_, conversation)| conversation),
            None => None,
        })
    }

    pub fn finish(&self, conversation: &Conversation) -> anyhow::Result<()> {
        let changed = self.connection()?.execute(
            "UPDATE conversations SET title=?2,data=?3,waiting=?4,updated=unixepoch() WHERE id=?1",
            params![
                conversation.session.session_id,
                conversation.title(),
                serde_json::to_string(conversation)?,
                !conversation.pending.is_empty()
            ],
        )?;
        anyhow::ensure!(changed == 1, "conversation was deleted");
        Ok(())
    }

    pub fn delete(&self, id: &str) -> anyhow::Result<()> {
        let connection = self.connection()?;
        connection.pragma_update(None, "secure_delete", "ON")?;
        connection.execute("DELETE FROM conversations WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn begin(
        &self,
        workspace: &Path,
        previous: &Conversation,
        interrupted: &Conversation,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            previous.session.session_id == interrupted.session.session_id,
            "conversation IDs differ"
        );
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Option<String> = tx
            .query_row(
                "SELECT data FROM conversations WHERE id=?1",
                [&previous.session.session_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(current) = current {
            anyhow::ensure!(
                serde_json::from_str::<serde_json::Value>(&current)?
                    == serde_json::to_value(previous)?,
                "conversation has changed"
            );
        } else {
            anyhow::ensure!(
                previous.session.events.is_empty(),
                "conversation was deleted"
            );
        }
        save_conversation(&tx, workspace, interrupted)?;
        tx.commit()?;
        Ok(())
    }
}

fn save_conversation(
    connection: &Connection,
    workspace: &Path,
    conversation: &Conversation,
) -> anyhow::Result<()> {
    connection.execute(
            "INSERT INTO conversations VALUES (?1,?2,?3,?4,?5,unixepoch())
             ON CONFLICT(id) DO UPDATE SET title=excluded.title,data=excluded.data,waiting=excluded.waiting,updated=excluded.updated",
            params![conversation.session.session_id, path_text(workspace)?, conversation.title(), serde_json::to_string(conversation)?, !conversation.pending.is_empty()],
        )?;
    Ok(())
}

fn path_text(path: &Path) -> anyhow::Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow::anyhow!("目录路径必须是有效文本"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_agent::agent::event::{Event, ToolCall};

    #[test]
    fn settings_and_session_survive_reopen_and_approval_is_claimed_once() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("app");
        let workspace = directory.path().join("selected-workspace");
        let store = Store::open(path.clone())?;
        let mut settings = store.settings()?;
        assert!(settings.features.code && settings.features.skills && settings.features.memory);
        assert!(!settings.features.audio);
        settings.features.memory = false;
        store.save_settings(&settings)?;
        let mut conversation = Conversation::default();
        let fresh = conversation.clone();
        conversation.session.events.push(Event::new(
            "turn",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: "延续这个会话".into(),
            }],
        ));
        conversation.pending.push(PendingToolCall {
            confirmation_message: "approve?".into(),
            tool_call: ToolCall {
                tool_call_id: "pending".into(),
                name: "delete_files".into(),
                arguments: serde_json::json!({}),
            },
        });
        conversation.refresh_approval();
        store.begin(&workspace, &fresh, &conversation)?;
        drop(store);

        let store = Store::open(path)?;
        assert!(!store.settings()?.features.memory);
        assert_eq!(store.list()?[0].title, "延续这个会话");
        let restored = store.latest(&workspace)?.unwrap();
        assert_eq!(restored.pending.len(), 1);
        assert!(restored.approval_id.is_none());
        let mut interrupted = restored.clone();
        interrupted.fail("interrupted");
        store.begin(&workspace, &restored, &interrupted)?;
        assert!(store.begin(&workspace, &restored, &interrupted).is_err());
        assert!(store.latest(&workspace)?.unwrap().pending.is_empty());
        Ok(())
    }

    #[test]
    fn deleted_history_cannot_be_recreated_by_a_stale_window() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let workspace = directory.path().join("workspace");
        let store = Store::open(directory.path().join("app"))?;
        let mut conversation = Conversation::default();
        let fresh = conversation.clone();
        conversation.session.events.push(Event::new(
            "turn",
            "user",
            vec![ContentItem::Message {
                role: "user".into(),
                content: "saved content".into(),
            }],
        ));
        store.begin(&workspace, &fresh, &conversation)?;
        store.finish(&conversation)?;
        store.delete(&conversation.session.session_id)?;
        assert!(store.list()?.is_empty());
        assert!(store.get(&conversation.session.session_id)?.is_none());
        assert!(
            store
                .begin(&workspace, &conversation, &conversation)
                .is_err()
        );
        assert!(store.finish(&conversation).is_err());
        Ok(())
    }
}
