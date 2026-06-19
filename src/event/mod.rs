use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde_json::Value;

use crate::session::SessionId;

pub type SharedEventQueue = Arc<Mutex<EventQueue>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    UserMessage,
    AssistantMessage,
    ToolCallRequested,
    ToolCallFinished,
    ToolCallFailed,
    Heartbeat,
    MainAgentTurn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub id: u64,
    pub kind: EventKind,
    pub timestamp: SystemTime,
    pub session_id: Option<SessionId>,
    pub source: String,
    pub payload: Value,
}

#[derive(Debug, Default)]
pub struct EventQueue {
    next_id: u64,
    events: VecDeque<Event>,
}

impl EventQueue {
    pub fn push(
        &mut self,
        kind: EventKind,
        session_id: Option<SessionId>,
        source: impl Into<String>,
        payload: Value,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.events.push_back(Event {
            id,
            kind,
            timestamp: SystemTime::now(),
            session_id,
            source: source.into(),
            payload,
        });
        id
    }

    pub fn iter(&self) -> impl Iterator<Item = &Event> {
        self.events.iter()
    }

    pub fn snapshot(&self) -> Vec<Event> {
        self.events.iter().cloned().collect()
    }

    pub fn events_after(&self, last_seen_id: Option<u64>) -> Vec<Event> {
        self.events
            .iter()
            .filter(|event| last_seen_id.is_none_or(|id| event.id > id))
            .cloned()
            .collect()
    }

    /// 保留 id > `threshold` 的事件，移除 id ≤ `threshold` 的旧事件。
    ///
    /// 用于潜意识 wake（night→day）后清理已被整理进长期记忆的旧事件，
    /// 避免 cross-session 事件队列无限增长。night 期间入队的新事件 id 更大，保留。
    pub fn retain_after(&mut self, threshold: u64) {
        self.events.retain(|event| event.id > threshold);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_after_drops_old_events_keeps_new() {
        let mut queue = EventQueue::default();
        let ids: Vec<u64> = (0..5)
            .map(|_| queue.push(EventKind::UserMessage, None, "test", serde_json::json!({})))
            .collect();
        // ids = [0,1,2,3,4]

        // waterline = id[2]，保留 id > 2 的事件
        queue.retain_after(ids[2]);

        let remaining: Vec<u64> = queue.iter().map(|e| e.id).collect();
        assert_eq!(remaining, vec![ids[3], ids[4]]);
    }

    #[test]
    fn retain_after_threshold_keeps_strictly_greater() {
        let mut queue = EventQueue::default();
        // push 3 个事件，id 为 0,1,2
        queue.push(EventKind::UserMessage, None, "test", serde_json::json!({}));
        queue.push(EventKind::AssistantMessage, None, "test", serde_json::json!({}));
        queue.push(EventKind::ToolCallRequested, None, "test", serde_json::json!({}));
        assert_eq!(queue.len(), 3);

        // retain_after(0)：保留 id > 0，即移除第一条
        queue.retain_after(0);
        assert_eq!(queue.len(), 2);
        let remaining: Vec<u64> = queue.iter().map(|e| e.id).collect();
        assert_eq!(remaining, vec![1, 2]);
    }
}
