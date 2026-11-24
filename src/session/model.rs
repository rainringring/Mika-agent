//! 保存一段会话的标识、事件、状态与时间戳。一次会话能跨多轮 Agent 执行。

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::Event;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub session_id: String,
    pub user_id: Option<String>,
    // 按会话顺序保存各轮消息和工具事件。同一轮产生的事件可以通过 execution_id 关联。
    pub events: Vec<Event>,
    pub state: State,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Session {
    pub fn new(session_id: String, user_id: Option<String>) -> Self {
        Session {
            session_id,
            user_id,
            events: Vec::new(),
            state: HashMap::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }
}

// 状态映射用于保存流程的中间数据，例如待审批的调用和待转交的 Agent 名称。
pub type State = HashMap<String, Value>;
