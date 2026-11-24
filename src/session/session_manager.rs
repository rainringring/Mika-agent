//! 定义加载、创建和保存会话的接口，并提供以会话 ID 为键的内存实现。

use std::{collections::HashMap, sync::Mutex};

use anyhow::Ok;

use crate::session::model::Session;

// Agent 通过这个契约读写会话。内存实现和其他存储实现可以由同一个运行入口使用。
#[async_trait::async_trait]
pub trait SessionManager: Send + Sync {
    async fn creat(&self, session_id: &str, user_id: Option<&str>) -> anyhow::Result<Session>;
    async fn get(&self, session_id: &str) -> anyhow::Result<Option<Session>>;
    async fn save(&self, session: Session) -> anyhow::Result<()>;
    async fn get_or_creat(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<Session>;
}

#[derive(Default)]
pub struct InMemorySessionManager {
    pub sessions: Mutex<HashMap<String, Session>>,
}

impl InMemorySessionManager {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait::async_trait]
impl SessionManager for InMemorySessionManager {
    async fn creat(&self, session_id: &str, user_id: Option<&str>) -> anyhow::Result<Session> {
        let mut guard = self.sessions.lock().unwrap();
        if guard.contains_key(session_id) {
            anyhow::bail!("session already exists: {session_id}")
        }

        let session = Session::new(session_id.to_owned(), user_id.map(str::to_owned));
        guard.insert(session_id.to_owned(), session.clone());
        Ok(session)
    }

    async fn get(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        Ok(self.sessions.lock().unwrap().get(session_id).cloned())
    }

    async fn save(&self, session: Session) -> anyhow::Result<()> {
        let mut guard = self.sessions.lock().unwrap();
        guard.insert(session.session_id.clone(), session);
        Ok(())
    }

    async fn get_or_creat(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<Session> {
        let mut guard = self.sessions.lock().unwrap();
        let session = guard
            .entry(session_id.to_owned())
            .or_insert_with(|| Session::new(session_id.to_owned(), user_id.map(str::to_string)))
            .clone();
        Ok(session)
    }
}
