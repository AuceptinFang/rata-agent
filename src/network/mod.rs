use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::runtime::Handle;

use crate::llm::{LlmClient, LlmMessage, Role};
use crate::proactive::run_subconscious_loop;
use crate::runtime::AgentRuntime;
use crate::session::SessionId;

const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkServerConfig {
    pub host: String,
    pub port: u16,
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ChatCompletionRequest {
    messages: Vec<LlmMessage>,
    #[allow(dead_code)]
    model: Option<String>,
    #[allow(dead_code)]
    stream: Option<bool>,
    metadata: Option<SourceMetadata>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SourceMetadata {
    pub platform: Option<String>,
    pub chat_id: Option<String>,
    pub chat_name: Option<String>,
    pub chat_type: Option<String>,
    pub chat_topic: Option<String>,
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub user_id_alt: Option<String>,
    pub chat_id_alt: Option<String>,
    pub thread_id: Option<String>,
    pub guild_id: Option<String>,
    pub parent_chat_id: Option<String>,
    pub message_id: Option<String>,
    pub is_bot: Option<bool>,
    pub session_id: Option<String>,
    pub description: Option<String>,
}

pub fn run_network_server<C: LlmClient + Clone + 'static>(
    agent: AgentRuntime<C>,
    config: NetworkServerConfig,
) -> Result<()> {
    run_network_server_with_agent(Arc::new(agent), config, true)
}

pub fn run_network_server_with_agent<C: LlmClient + Clone + 'static>(
    agent: Arc<AgentRuntime<C>>,
    config: NetworkServerConfig,
    start_subconscious: bool,
) -> Result<()> {
    let listener = TcpListener::bind((config.host.as_str(), config.port)).with_context(|| {
        format!(
            "failed to bind network server on {}:{}",
            config.host, config.port
        )
    })?;
    let executor = tokio::runtime::Runtime::new().context("failed to create network runtime")?;
    let handle = executor.handle().clone();
    if start_subconscious {
        let (
            subconscious_interval,
            subconscious_llm,
            emotion,
            subconscious_state,
            emotion_path,
            events,
            short_term_max_messages,
        ) = (
            std::time::Duration::from_secs(agent.config().heartbeat.interval_seconds),
            agent.clone_llm(),
            agent.shared_emotion(),
            agent.subconscious_state(),
            agent.emotion_path(),
            agent.shared_events(),
            agent.config().memory.short_term_max_messages,
        );
        // 构造潜意识 ToolRegistry：inner.lua 的 shell 工具 + 原生状态工具
        let mut sub_tools = crate::tool::ToolRegistry::load_lua_file("inner.lua")
            .unwrap_or_else(|error| {
                eprintln!("failed to load inner.lua: {error:#}; subconscious tools limited");
                crate::tool::ToolRegistry::default()
            });
        for native in crate::proactive::build_subconscious_tools(
            emotion.clone(),
            subconscious_state.clone(),
            emotion_path.clone(),
        ) {
            if let Err(error) = sub_tools.register_native(native) {
                eprintln!("failed to register subconscious native tool: {error:#}");
            }
        }
        // 加载潜意识 day/night skill 全文作系统提示词
        let prompts = crate::skill::SkillRegistry::load_from_dir("skills")
            .map(|reg| crate::proactive::load_subconscious_prompts(&reg))
            .unwrap_or_else(|error| {
                eprintln!("failed to load skills for subconscious: {error:#}");
                crate::proactive::load_subconscious_prompts(&crate::skill::SkillRegistry::default())
            });
        thread::spawn(move || {
            run_subconscious_loop(
                events,
                subconscious_interval,
                subconscious_llm,
                emotion,
                subconscious_state,
                emotion_path,
                sub_tools,
                short_term_max_messages,
                prompts,
                |entry| {
                    eprintln!("bedroom / {}\n{}", entry.title, entry.body);
                    true
                },
            );
        });
    }

    for stream in listener.incoming() {
        let stream = stream.context("failed to accept network connection")?;
        let agent = agent.clone();
        let handle = handle.clone();
        thread::spawn(move || {
            if let Err(error) = handle_connection(stream, agent, handle) {
                eprintln!("network request failed: {error:#}");
            }
        });
    }

    Ok(())
}

fn handle_connection<C: LlmClient>(
    mut stream: TcpStream,
    agent: Arc<AgentRuntime<C>>,
    executor: Handle,
) -> Result<()> {
    let request = match read_http_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            write_json_response(&mut stream, 400, "Bad Request", &error.to_string())?;
            return Ok(());
        }
    };

    if request.method != "POST" || request.path != "/v1/chat/completions" {
        write_json_response(&mut stream, 404, "Not Found", "not found")?;
        return Ok(());
    }

    let chat_request: ChatCompletionRequest =
        serde_json::from_slice(&request.body).context("request body must be JSON")?;
    let user_message = last_user_message(&chat_request.messages)
        .context("messages must include at least one user message")?
        .to_string();
    let session_id = session_id_from_request(&chat_request, &request.headers)
        .unwrap_or_else(|| "hermes-default".to_string());

    let debug_path = if chat_request.metadata.is_some() {
        "/tmp/rata-hermes-last-meta.json"
    } else {
        "/tmp/rata-hermes-last-body.json"
    };
    let _ = std::fs::write(
        debug_path,
        serde_json::to_string_pretty(&chat_request).unwrap_or_default(),
    );

    let result = executor.block_on(agent.handle_session_message_with_progress(
        SessionId::new(session_id.clone()),
        user_message,
        |_| {},
    ));

    match result {
        Ok(answer) => {
            agent.record_main_turn(
                Some(SessionId::new(session_id.clone())),
                "network",
                format!(
                    "network session {session_id} complete; answer: {}",
                    preview_text(&answer, 240)
                ),
            );
            write_sse_response(&mut stream, &answer)?;
        }
        Err(error) => {
            let message = error.to_string();
            let session_id = SessionId::new(session_id);
            agent.record_error(Some(session_id.clone()), "network", message.clone());
            agent.record_main_turn(
                Some(session_id),
                "network",
                format!(
                    "network session failed; error: {}",
                    preview_text(&message, 240)
                ),
            );
            write_json_response(&mut stream, 500, "Internal Server Error", &message)?;
        }
    }
    Ok(())
}

fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .context("failed to read request line")?;
    let parts = request_line.split_whitespace().collect::<Vec<_>>();
    if parts.len() != 3 {
        bail!("invalid request line");
    }

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .context("failed to read request headers")?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            bail!("invalid header line");
        };
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }

    let content_length = headers
        .get("content-length")
        .context("content-length header is required")?
        .parse::<usize>()
        .context("content-length must be an integer")?;
    if content_length > MAX_REQUEST_BODY_BYTES {
        bail!("request body is too large");
    }

    let mut body = vec![0; content_length];
    reader
        .read_exact(&mut body)
        .context("failed to read request body")?;

    Ok(HttpRequest {
        method: parts[0].to_string(),
        path: parts[1].to_string(),
        headers,
        body,
    })
}

fn last_user_message(messages: &[LlmMessage]) -> Option<&str> {
    messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map(|message| message.content.as_str())
}

fn session_id_from_request(
    request: &ChatCompletionRequest,
    headers: &HashMap<String, String>,
) -> Option<String> {
    request
        .metadata
        .as_ref()
        .and_then(|m| m.session_id.as_deref())
        .filter(|v| !v.trim().is_empty())
        .map(String::from)
        .or_else(|| {
            headers
                .get("x-hermes-session-id")
                .filter(|v| !v.trim().is_empty())
                .cloned()
        })
        .or_else(|| {
            headers
                .get("x-hermes-metadata")
                .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                .and_then(|v| v.get("session_id")?.as_str().map(String::from))
        })
}

fn preview_text(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let preview = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

fn write_sse_response(stream: &mut TcpStream, answer: &str) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
    )?;
    if !answer.is_empty() {
        write!(stream, "{}", sse_content_event(answer)?)?;
    }
    write!(stream, "data: [DONE]\n\n")?;
    stream.flush()?;
    Ok(())
}

fn sse_content_event(content: &str) -> Result<String> {
    let payload = json!({
        "choices": [
            {
                "delta": {
                    "content": content,
                }
            }
        ]
    });
    Ok(format!("data: {}\n\n", serde_json::to_string(&payload)?))
}

fn write_json_response(
    stream: &mut TcpStream,
    status_code: u16,
    status_text: &str,
    message: &str,
) -> Result<()> {
    let body = serde_json::to_string(&json!({
        "error": {
            "message": message,
        }
    }))?;
    write!(
        stream,
        "HTTP/1.1 {status_code} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_last_user_message() {
        let messages = vec![
            LlmMessage {
                role: Role::User,
                content: "old".to_string(),
            },
            LlmMessage {
                role: Role::Assistant,
                content: "reply".to_string(),
            },
            LlmMessage {
                role: Role::User,
                content: "current".to_string(),
            },
        ];

        assert_eq!(last_user_message(&messages), Some("current"));
    }

    #[test]
    fn formats_openai_compatible_sse_content_event() {
        let event = sse_content_event("第一段").unwrap();

        assert!(event.starts_with("data: "));
        assert!(event.ends_with("\n\n"));
        assert!(event.contains("\"choices\""));
        assert!(event.contains("\"delta\""));
        assert!(event.contains("\"content\":\"第一段\""));
    }
}
