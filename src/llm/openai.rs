use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::config::ModelConfig;
use crate::tool::ToolDefinition;

use super::{BoxFuture, LlmClient, LlmMessage, LlmRequest, LlmResponse, LlmToolCall};

/// 适配了openai 协议的客户端
#[derive(Debug, Clone)]
pub struct OAiClient {
    client: reqwest::Client,
    config: ModelConfig,
    api_key: String,
}

impl OAiClient {
    pub fn new(config: ModelConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_seconds))
            .build()
            .context("failed to build reqwest client")?;
        let api_key = config.api_key.clone();
        Ok(Self {
            client,
            config,
            api_key,
        })
    }

    fn chat_completions_url(&self) -> String {
        format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        )
    }
}

#[derive(Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
}

/// 从 SSE stream 中组装 tool calls。中转站（如 aether）可能在非流式
/// 响应里丢掉 tool_calls[].function.name，但 SSE 事件中 name 完好。
fn assemble_from_sse(raw: &str) -> Result<(String, Vec<LlmToolCall>)> {
    let mut content = String::new();
    let mut builders: BTreeMap<usize, ToolCallBuilder> = BTreeMap::new();

    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let v: JsonValue = serde_json::from_str(data).context("failed to parse SSE event")?;
        let delta = &v["choices"][0]["delta"];

        // 文本 / 推理内容
        if let Some(c) = delta["content"].as_str() {
            content.push_str(c);
        }
        if let Some(rc) = delta["reasoning_content"].as_str() {
            content.push_str(rc);
        }

        // 工具调用增量
        if let Some(tcs) = delta["tool_calls"].as_array() {
            for tc in tcs {
                let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                let b = builders.entry(idx).or_default();
                if let Some(id) = tc["id"].as_str() {
                    b.id = id.to_string();
                }
                if let Some(n) = tc["function"]["name"].as_str() {
                    if !n.is_empty() {
                        b.name = n.to_string();
                    }
                }
                if let Some(a) = tc["function"]["arguments"].as_str() {
                    b.arguments.push_str(a);
                }
            }
        }
    }

    let tool_calls: Vec<LlmToolCall> = builders
        .into_values()
        .map(|b| {
            let arguments = serde_json::from_str(&b.arguments)
                .unwrap_or_else(|_| JsonValue::String(b.arguments.clone()));
            LlmToolCall {
                id: b.id,
                name: b.name,
                arguments,
            }
        })
        .collect();

    Ok((content, tool_calls))
}

impl LlmClient for OAiClient {
    fn complete<'a>(&'a self, request: LlmRequest) -> BoxFuture<'a, Result<LlmResponse>> {
        Box::pin(async move {
            let tools = request
                .tools
                .into_iter()
                .map(|function| ChatCompletionTool {
                    r#type: "function",
                    function,
                })
                .collect::<Vec<_>>();

            let body = ChatCompletionRequest {
                model: self.config.model.clone(),
                messages: request.messages,
                tools: if tools.is_empty() { None } else { Some(tools) },
                max_tokens: self.config.max_tokens,
                stream: true,
            };

            let response = self
                .client
                .post(self.chat_completions_url())
                .bearer_auth(&self.api_key)
                .json(&body)
                .send()
                .await
                .context("LLM request failed")?;

            let status = response.status();
            let body_text = response
                .text()
                .await
                .context("failed to read LLM response")?;
            if !status.is_success() {
                bail!("LLM request failed with status {status}: {body_text}");
            }

            let (content, tool_calls) = assemble_from_sse(&body_text)
                .with_context(|| format!("failed to parse SSE stream: {body_text}"))?;

            Ok(LlmResponse {
                content,
                tool_calls,
                raw_body: Some(body_text),
            })
        })
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<LlmMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ChatCompletionTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    stream: bool,
}

#[derive(Debug, Serialize)]
struct ChatCompletionTool {
    r#type: &'static str,
    function: ToolDefinition,
}
