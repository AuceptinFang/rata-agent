use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Context, Result};

use crate::llm::{LlmMessage, Role};
use crate::memory::ShortTermMemory;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn user() -> Self {
        Self::new("user-input")
    }

    pub fn heartbeat() -> Self {
        Self::new("self-heartbeat")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    memory: ShortTermMemory,
}

impl Session {
    pub fn new(id: SessionId, title: impl Into<String>, short_term_max_messages: usize) -> Self {
        Self {
            id,
            title: title.into(),
            memory: ShortTermMemory::new(short_term_max_messages),
        }
    }

    pub fn push_message(&mut self, role: Role, content: impl Into<String>) {
        self.memory.push(role, content);
    }

    pub fn messages(&self) -> Vec<LlmMessage> {
        self.memory.messages().cloned().collect()
    }
}

#[derive(Debug)]
pub struct SessionManager {
    sessions: Mutex<HashMap<SessionId, Session>>,
}

impl SessionManager {
    pub fn new(short_term_max_messages: usize) -> Self {
        let mut sessions = HashMap::new();
        sessions.insert(
            SessionId::user(),
            Session::new(SessionId::user(), "User Input", short_term_max_messages),
        );
        sessions.insert(
            SessionId::heartbeat(),
            Session::new(
                SessionId::heartbeat(),
                "Self Heartbeat",
                short_term_max_messages,
            ),
        );
        Self {
            sessions: Mutex::new(sessions),
        }
    }

    pub fn get(&self, id: &SessionId) -> Option<Session> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn push_message(
        &self,
        id: &SessionId,
        role: Role,
        content: impl Into<String>,
    ) -> Result<()> {
        self.sessions
            .lock()
            .unwrap()
            .get_mut(id)
            .context("session is missing")?
            .push_message(role, content);
        Ok(())
    }

    pub fn get_or_create(
        &self,
        id: SessionId,
        title: impl Into<String>,
        short_term_max_messages: usize,
    ) {
        self.sessions
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_insert_with(|| Session::new(id, title, short_term_max_messages));
    }
}
