use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    UserMessage(String),
    Heartbeat,
    Shutdown,
}

pub trait InputSource: Send {
    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, anyhow::Result<InputEvent>>;
}

#[derive(Debug, Default)]
pub struct TestInputSource {
    events: std::collections::VecDeque<InputEvent>,
}

impl TestInputSource {
    pub fn new(events: impl IntoIterator<Item = InputEvent>) -> Self {
        Self {
            events: events.into_iter().collect(),
        }
    }
}

impl InputSource for TestInputSource {
    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, anyhow::Result<InputEvent>> {
        Box::pin(async move { Ok(self.events.pop_front().unwrap_or(InputEvent::Shutdown)) })
    }
}
