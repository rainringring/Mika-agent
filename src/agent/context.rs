//! 保存一次执行的会话、步骤和 token 用量，并通过观察器向调用方发布进度。

use std::{fmt, sync::Arc};

use serde::Serialize;
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::{
    agent::event::Event,
    session::model::{Session, State},
};

// 一条更新只携带当前通知所需的数据。文本和事件通过引用交给同步观察器，随后仍由执行上下文负责保存正式事件。
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnUpdate<'a> {
    Step {
        agent: &'a str,
    },
    Reasoning {
        agent: &'a str,
    },
    PreparingTool {
        agent: &'a str,
    },
    Retrying {
        agent: &'a str,
    },
    // 这是桌面后端刷新等待时限的内部信号。Serde 跳过该变体，界面只接收面向展示的事件。
    #[serde(skip)]
    FileWritePayload,
    Text {
        agent: &'a str,
        delta: &'a str,
    },
    Event {
        event: &'a Event,
    },
}

type UpdateHandler = dyn Fn(TurnUpdate<'_>) + Send + Sync;

// 复制上下文时共享进度回调和补充消息的接收端。
#[derive(Clone)]
pub struct TurnObserver {
    handler: Arc<UpdateHandler>,
    supplements: Option<Arc<Mutex<mpsc::Receiver<Event>>>>,
}

impl TurnObserver {
    pub fn new(handler: impl Fn(TurnUpdate<'_>) + Send + Sync + 'static) -> Self {
        Self {
            handler: Arc::new(handler),
            supplements: None,
        }
    }

    pub fn with_supplements(mut self, receiver: mpsc::Receiver<Event>) -> Self {
        self.supplements = Some(Arc::new(Mutex::new(receiver)));
        self
    }
}

impl fmt::Debug for TurnObserver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TurnObserver")
    }
}

// 这里累计模型服务报告的用量。每次响应中的总量和输入、输出计数分别累加。
#[derive(Debug, Clone, Copy, Default)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

impl TokenUsage {
    pub fn add(&mut self, prompt_tokens: u32, completion_tokens: u32, total_tokens: u32) {
        self.prompt_tokens += prompt_tokens;
        self.completion_tokens += completion_tokens;
        self.total_tokens += total_tokens;
    }
}

#[derive(Debug, Clone)]
pub struct ExecutionContext {
    pub execution_id: String,
    pub current_step: u32,
    pub final_result: Option<String>,
    pub usage: TokenUsage,
    pub session: Session,
    pub(crate) observer: Option<TurnObserver>,
}

impl ExecutionContext {
    pub fn new(session: Session) -> Self {
        Self {
            execution_id: Uuid::new_v4().to_string(),
            current_step: 0,
            final_result: None,
            usage: TokenUsage::default(),
            session,
            observer: None,
        }
    }

    // 先借用 event 通知观察器，再把 event 的所有权移进会话历史。
    pub fn add_event(&mut self, event: Event) {
        self.notify(TurnUpdate::Event { event: &event });
        self.session.events.push(event);
    }

    pub(crate) fn notify(&self, update: TurnUpdate<'_>) {
        if let Some(observer) = &self.observer {
            (observer.handler)(update);
        }
    }

    pub(crate) async fn next_supplement(&self) -> Event {
        if let Some(inbox) = self
            .observer
            .as_ref()
            .and_then(|observer| observer.supplements.as_ref())
            && let Some(event) = inbox.lock().await.recv().await
        {
            return event;
        }
        std::future::pending().await
    }

    pub(crate) fn apply_queued_supplements(&mut self) -> bool {
        let Some(inbox) = self
            .observer
            .as_ref()
            .and_then(|observer| observer.supplements.clone())
        else {
            return false;
        };
        let Ok(mut inbox) = inbox.try_lock() else {
            return false;
        };
        let mut applied = false;
        while let Ok(event) = inbox.try_recv() {
            self.add_supplement(event);
            applied = true;
        }
        applied
    }

    pub(crate) fn add_supplement(&mut self, mut event: Event) {
        event.execution_id.clone_from(&self.execution_id);
        self.add_event(event);
    }

    pub fn events(&self) -> Vec<Event> {
        self.session.events.clone()
    }

    pub fn state_mut(&mut self) -> &mut State {
        &mut self.session.state
    }

    pub fn increment_step(&mut self) {
        self.current_step += 1;
    }
}
