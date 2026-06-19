use std::collections::VecDeque;

use crate::llm::{LlmMessage, Role};

#[derive(Debug, Clone)]
pub struct ShortTermMemory {
    max_messages: usize,
    messages: VecDeque<LlmMessage>,
}

impl ShortTermMemory {
    pub fn new(max_messages: usize) -> Self {
        assert!(max_messages > 0, "max_messages must be greater than zero");
        Self {
            max_messages,
            messages: VecDeque::new(),
        }
    }

    pub fn push(&mut self, role: Role, content: impl Into<String>) {
        self.messages.push_back(LlmMessage {
            role,
            content: content.into(),
        });
        while self.messages.len() > self.max_messages {
            self.messages.pop_front();
        }
    }

    pub fn messages(&self) -> impl Iterator<Item = &LlmMessage> {
        self.messages.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_recent_messages() {
        let mut memory = ShortTermMemory::new(2);
        memory.push(Role::User, "one");
        memory.push(Role::Assistant, "two");
        memory.push(Role::User, "three");

        let messages = memory
            .messages()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(messages, vec!["two", "three"]);
    }
}
