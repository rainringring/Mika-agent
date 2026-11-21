use std::{fmt, sync::Arc};

use serde::Serialize;
use uuid::Uuid;

use crate::{
    agent::event::Event,
    session::model::{Session, State},
};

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

#[derive(Clone)]
pub struct TurnObserver(Arc<UpdateHandler>);

impl TurnObserver {
    pub fn new(handler: impl Fn(TurnUpdate<'_>) + Send + Sync + 'static) -> Self {
        Self(Arc::new(handler))
    }
}

impl fmt::Debug for TurnObserver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TurnObserver")
    }
}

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

    pub fn add_event(&mut self, event: Event) {
        self.notify(TurnUpdate::Event { event: &event });
        self.session.events.push(event);
    }

    pub(crate) fn notify(&self, update: TurnUpdate<'_>) {
        if let Some(observer) = &self.observer {
            (observer.0)(update);
        }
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
