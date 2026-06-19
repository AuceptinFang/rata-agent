mod openai;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::tool::ToolDefinition;

pub use openai::OAiClient;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LlmMessage {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmResponse {
    pub content: String,
    pub tool_calls: Vec<LlmToolCall>,
    pub raw_body: Option<String>,
}

impl LlmResponse {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            tool_calls: Vec::new(),
            raw_body: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmToolCall {
    pub id: String,
    pub name: String,
    pub arguments: JsonValue,
}

pub trait LlmClient: Send + Sync {
    fn complete<'a>(&'a self, request: LlmRequest) -> BoxFuture<'a, Result<LlmResponse>>;
}

#[derive(Debug, Clone)]
pub struct MockLlmClient {
    responses: Arc<Mutex<VecDeque<LlmResponse>>>,
}

impl MockLlmClient {
    pub fn new(response: impl Into<String>) -> Self {
        Self::from_responses([LlmResponse::text(response)])
    }

    pub fn from_responses(responses: impl IntoIterator<Item = LlmResponse>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(responses.into_iter().collect())),
        }
    }
}

impl LlmClient for MockLlmClient {
    fn complete<'a>(&'a self, _request: LlmRequest) -> BoxFuture<'a, Result<LlmResponse>> {
        Box::pin(async move {
            let mut responses = self.responses.lock().expect("mock responses lock poisoned");
            Ok(responses
                .pop_front()
                .unwrap_or_else(|| LlmResponse::text("")))
        })
    }
}
