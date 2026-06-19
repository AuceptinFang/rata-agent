use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::config::AppConfig;
use crate::llm::{LlmResponse, MockLlmClient};
use crate::runtime::{AgentRuntime, RuntimeProgress};
use crate::tool::ToolRegistry;
use crate::ui::message::Speaker;
use crate::ui::worker::{WorkerEvent, progress_update};

fn test_app(response: impl Into<String>) -> App<MockLlmClient> {
    let config = AppConfig::default();
    let tools = ToolRegistry::default();
    let llm = MockLlmClient::from_responses([LlmResponse::text(response)]);
    let runtime = AgentRuntime::new(config, tools, llm);
    let executor = tokio::runtime::Runtime::new().unwrap();
    App::new(Arc::new(runtime), executor, "Ready")
}

#[test]
fn submit_message_sets_pending_before_worker_response() {
    let mut app = test_app("hello");
    app.input = "ping".to_string();

    app.submit_message();

    assert!(app.pending);
    assert_eq!(app.input, "");
    assert_eq!(app.messages.last().unwrap().content, "ping");
}

#[test]
fn pending_submit_is_ignored() {
    let mut app = test_app("hello");
    app.pending = true;
    app.input = "second".to_string();

    app.submit_message();

    assert_eq!(app.input, "second");
    assert_eq!(app.messages.len(), 1);
}

#[test]
fn collect_worker_response_appends_assistant_message() {
    let mut app = test_app("hello");
    app.input = "ping".to_string();
    app.submit_message();

    for _ in 0..100 {
        app.collect_worker_responses();
        if !app.pending {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(!app.pending);
    assert_eq!(app.messages.last().unwrap().content, "hello");
    assert!(app.status.contains("events recorded"));
}

#[test]
fn progress_updates_append_visible_messages() {
    let mut app = test_app("hello");
    app.messages.clear();

    app.response_rx = {
        let (tx, rx) = mpsc::channel();
        tx.send(WorkerEvent::Progress(progress_update(
            RuntimeProgress::ToolCalling {
                name: "run_shell_command".to_string(),
                arguments: serde_json::json!({ "command": "ls" }),
            },
        )))
        .unwrap();
        rx
    };

    app.collect_worker_responses();

    assert_eq!(app.messages.len(), 1);
    assert_eq!(app.messages[0].speaker, Speaker::Tool);
    assert!(app.messages[0].content.contains("run_shell_command"));
    assert!(app.messages[0].content.contains("\"command\":\"ls\""));
}

#[test]
fn prompt_snapshot_updates_overlay_content() {
    let mut app = test_app("hello");

    app.response_rx = {
        let (tx, rx) = mpsc::channel();
        tx.send(WorkerEvent::PromptSnapshot("full prompt".to_string()))
            .unwrap();
        rx
    };

    app.collect_worker_responses();

    assert_eq!(app.latest_main_prompt, "full prompt");
}

#[test]
fn cursor_position_wraps_with_input_width() {
    let mut app = test_app("hello");
    app.input = "abcdef".to_string();
    app.character_index = app.input.chars().count();

    assert_eq!(app.cursor_visual_position(3), (2, 0));
}
