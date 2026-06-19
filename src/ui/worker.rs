use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::Result as AnyhowResult;

use crate::emotion::SharedEmotion;
use crate::event::SharedEventQueue;
use crate::llm::LlmClient;
use crate::proactive::{BedroomEntry, SharedSubconsciousState, run_subconscious_loop};
use crate::runtime::{AgentRuntime, RuntimeProgress};
use crate::session::SessionId;

use super::message::Speaker;

pub(super) enum WorkerRequest {
    UserMessage(String),
}

pub(super) enum WorkerEvent {
    Progress(ProgressUpdate),
    Bedroom(BedroomUpdate),
    PromptSnapshot(String),
    Complete(WorkerComplete),
}

pub(super) struct ProgressUpdate {
    pub(super) status: String,
    pub(super) speaker: Speaker,
    pub(super) content: String,
}

pub(super) struct WorkerComplete {
    pub(super) result: AnyhowResult<String>,
    pub(super) event_count: usize,
}

pub(super) struct BedroomUpdate {
    pub(super) title: String,
    pub(super) content: String,
}

pub(super) fn run_worker<C: LlmClient>(
    agent: Arc<AgentRuntime<C>>,
    executor: tokio::runtime::Runtime,
    request_rx: mpsc::Receiver<WorkerRequest>,
    response_tx: mpsc::Sender<WorkerEvent>,
) {
    while let Ok(request) = request_rx.recv() {
        match request {
            WorkerRequest::UserMessage(content) => {
                let progress_tx = response_tx.clone();
                let result = executor.block_on(agent.handle_user_message_with_progress(
                    content,
                    move |progress| {
                        if let RuntimeProgress::PromptBuilt { prompt } = progress {
                            let _ = progress_tx.send(WorkerEvent::PromptSnapshot(prompt));
                            return;
                        }
                        let update = progress_update(progress);
                        let _ = progress_tx.send(WorkerEvent::Progress(update));
                    },
                ));
                let event_count = agent.event_count();
                let turn_summary = match &result {
                    Ok(content) => format!(
                        "main turn complete; events recorded: {event_count}; answer: {}",
                        preview_text(content, 240)
                    ),
                    Err(error) => format!(
                        "main turn failed; events recorded: {event_count}; error: {}",
                        preview_text(&error.to_string(), 240)
                    ),
                };
                agent.record_main_turn(Some(SessionId::user()), "tui-worker", turn_summary);
                if let Err(error) = &result {
                    agent.record_error(
                        Some(SessionId::user()),
                        "tui-worker",
                        error.to_string(),
                    );
                }
                if response_tx
                    .send(WorkerEvent::Complete(WorkerComplete {
                        result,
                        event_count,
                    }))
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

pub(super) fn run_bedroom_loop(
    events: SharedEventQueue,
    response_tx: mpsc::Sender<WorkerEvent>,
    interval: Duration,
    llm: impl LlmClient,
    emotion: SharedEmotion,
    shared_state: SharedSubconsciousState,
    emotion_path: Option<PathBuf>,
    tools: crate::tool::ToolRegistry,
    short_term_max_messages: usize,
    prompts: crate::proactive::SubconsciousPrompts,
) {
    run_subconscious_loop(
        events,
        interval,
        llm,
        emotion,
        shared_state,
        emotion_path,
        tools,
        short_term_max_messages,
        prompts,
        move |entry| {
            response_tx
                .send(WorkerEvent::Bedroom(BedroomUpdate::from(entry)))
                .is_ok()
        },
    );
}

impl From<BedroomEntry> for BedroomUpdate {
    fn from(value: BedroomEntry) -> Self {
        Self {
            title: value.title,
            content: value.body,
        }
    }
}

pub(super) fn progress_update(progress: RuntimeProgress) -> ProgressUpdate {
    match progress {
        RuntimeProgress::PromptBuilt { .. } => ProgressUpdate {
            status: "Main prompt captured.".to_string(),
            speaker: Speaker::System,
            content: "main prompt captured".to_string(),
        },
        RuntimeProgress::Thinking { round } => ProgressUpdate {
            status: "Cooking... thinking through the next step.".to_string(),
            speaker: Speaker::Thinking,
            content: if round == 1 {
                "Cooking... thinking through the request.".to_string()
            } else {
                format!("Cooking... reading tool results, round {round}.")
            },
        },
        RuntimeProgress::ToolCalling { name, arguments } => ProgressUpdate {
            status: format!("Calling tool `{name}`..."),
            speaker: Speaker::Tool,
            content: format!("Calling `{name}`\narguments: {}", compact_json(&arguments)),
        },
        RuntimeProgress::ToolFinished {
            name,
            output_preview,
        } => ProgressUpdate {
            status: format!("Tool `{name}` finished; cooking the answer..."),
            speaker: Speaker::Tool,
            content: if output_preview.trim().is_empty() {
                format!("`{name}` finished with empty output.")
            } else {
                format!(
                    "`{name}` finished\n{}",
                    fold_lines(output_preview.trim_end(), 2)
                )
            },
        },
        RuntimeProgress::ToolFailed { name, error } => ProgressUpdate {
            status: format!("Tool `{name}` failed."),
            speaker: Speaker::Error,
            content: format!("`{name}` failed\n{error}"),
        },
    }
}

fn compact_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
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

fn fold_lines(value: &str, visible_lines: usize) -> String {
    let lines = value.lines().collect::<Vec<_>>();
    if lines.len() <= visible_lines {
        return value.to_string();
    }

    let mut visible = lines
        .iter()
        .take(visible_lines)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    visible.push_str(&format!(
        "\n... folded {} more lines",
        lines.len() - visible_lines
    ));
    visible
}
