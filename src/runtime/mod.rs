use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use serde_json::json;

use crate::config::AppConfig;
use crate::emotion::{EmotionState, SharedEmotion};
use crate::event::{Event, EventKind, EventQueue, SharedEventQueue};
use crate::llm::{LlmClient, LlmMessage, LlmRequest, Role};
use crate::persona::Persona;
use crate::proactive::{SharedSubconsciousState, SubconsciousState};
use crate::session::{SessionId, SessionManager};
use crate::skill::SkillRegistry;
use crate::tool::{ToolCall, ToolRegistry};

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeProgress {
    PromptBuilt {
        prompt: String,
    },
    Thinking {
        round: usize,
    },
    ToolCalling {
        name: String,
        arguments: serde_json::Value,
    },
    ToolFinished {
        name: String,
        output_preview: String,
    },
    ToolFailed {
        name: String,
        error: String,
    },
}

#[derive(Debug)]
pub struct AgentRuntime<C> {
    config: AppConfig,
    sessions: SessionManager,
    events: SharedEventQueue,
    tools: ToolRegistry,
    skills: SkillRegistry,
    persona: Persona,
    llm: C,
    emotion: SharedEmotion,
    subconscious_state: SharedSubconsciousState,
    emotion_path: Option<PathBuf>,
    cancel_flag: Arc<AtomicBool>,
}

impl<C: LlmClient> AgentRuntime<C> {
    pub fn new(config: AppConfig, tools: ToolRegistry, llm: C) -> Self {
        Self::new_with_subconscious_state(
            config,
            tools,
            llm,
            EmotionState::default(),
            SubconsciousState::default(),
            None,
        )
    }

    pub fn new_with_emotion_file(
        config: AppConfig,
        tools: ToolRegistry,
        llm: C,
        emotion_path: impl AsRef<Path>,
        emotion: EmotionState,
    ) -> Self {
        Self::new_with_subconscious_state(
            config,
            tools,
            llm,
            emotion,
            SubconsciousState::default(),
            Some(emotion_path.as_ref().to_path_buf()),
        )
    }

    fn new_with_subconscious_state(
        config: AppConfig,
        tools: ToolRegistry,
        llm: C,
        emotion: EmotionState,
        subconscious_state: SubconsciousState,
        emotion_path: Option<PathBuf>,
    ) -> Self {
        let sessions = SessionManager::new(config.memory.short_term_max_messages);
        Self {
            config,
            sessions,
            events: std::sync::Arc::new(std::sync::Mutex::new(EventQueue::default())),
            tools,
            skills: SkillRegistry::default(),
            persona: Persona::default(),
            llm,
            emotion: std::sync::Arc::new(std::sync::Mutex::new(emotion)),
            subconscious_state: std::sync::Arc::new(std::sync::Mutex::new(subconscious_state)),
            emotion_path,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_skills(mut self, skills: SkillRegistry) -> Self {
        self.skills = skills;
        self
    }

    pub fn with_persona(mut self, persona: Persona) -> Self {
        self.persona = persona;
        self
    }

    pub async fn handle_user_message(&self, content: impl Into<String>) -> Result<String> {
        self.handle_session_message_with_progress(SessionId::user(), content, |_| {})
            .await
    }

    pub async fn handle_user_message_with_progress(
        &self,
        content: impl Into<String>,
        mut progress: impl FnMut(RuntimeProgress),
    ) -> Result<String> {
        self.handle_session_message_with_progress(SessionId::user(), content, &mut progress)
            .await
    }

    pub async fn handle_session_message(
        &self,
        session_id: SessionId,
        content: impl Into<String>,
    ) -> Result<String> {
        self.handle_session_message_with_progress(session_id, content, |_| {})
            .await
    }

    pub async fn handle_session_message_with_progress(
        &self,
        session_id: SessionId,
        content: impl Into<String>,
        mut progress: impl FnMut(RuntimeProgress),
    ) -> Result<String> {
        let content = content.into();
        self.sessions.get_or_create(
            session_id.clone(),
            session_id.as_str(),
            self.config.memory.short_term_max_messages,
        );

        self.push_event(
            EventKind::UserMessage,
            Some(session_id.clone()),
            "user",
            json!({ "content": content }),
        );

        self.sessions
            .push_message(&session_id, Role::User, &content)?;

        // 昼夜门控：night 期间主 Agent 只接收消息、不调用 LLM。
        // 用户消息已入事件队列（供潜意识 night 结束后处理）并写入短期记忆，
        // 但 runtime 不跑工具循环，直接返回占位回复。
        let time = self
            .emotion
            .lock()
            .map(|em| em.time)
            .unwrap_or_default();
        if time == crate::emotion::TimeOfDay::Night {
            let placeholder = "(sleeping: the subconscious is consolidating memory. Your message is queued for the next day.)".to_string();
            self.sessions
                .push_message(&session_id, Role::Assistant, &placeholder)?;
            return Ok(placeholder);
        }

        self.cancel_flag.store(false, Ordering::SeqCst);

        let ctx = MainLoopContext {
            runtime: self,
            session_id: &session_id,
        };
        let answer = crate::agent_loop::run_tool_loop(
            &self.llm,
            ctx,
            &self.cancel_flag,
            |event| progress(map_loop_event(event)),
            format_llm_request,
        )
        .await?;

        // 收尾：把最终回复写入 session 短期记忆与事件队列。
        // （取消时 run_tool_loop 返回 "(cancelled)"，原行为也是写进 session 后返回。）
        self.sessions
            .push_message(&session_id, Role::Assistant, &answer)?;
        if answer != "(cancelled)" {
            self.push_event(
                EventKind::AssistantMessage,
                Some(session_id),
                "main-agent",
                json!({ "content": answer }),
            );
        }
        Ok(answer)
    }

    pub fn events(&self) -> Vec<Event> {
        self.events
            .lock()
            .map(|events| events.snapshot())
            .unwrap_or_default()
    }

    pub fn event_count(&self) -> usize {
        self.events.lock().map(|events| events.len()).unwrap_or(0)
    }

    pub fn shared_events(&self) -> SharedEventQueue {
        self.events.clone()
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn subconscious_state(&self) -> SharedSubconsciousState {
        self.subconscious_state.clone()
    }

    pub fn shared_emotion(&self) -> SharedEmotion {
        self.emotion.clone()
    }

    pub fn emotion_path(&self) -> Option<PathBuf> {
        self.emotion_path.clone()
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn shared_cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel_flag.clone()
    }

    pub fn clone_llm(&self) -> C
    where
        C: Clone,
    {
        self.llm.clone()
    }

    pub fn record_error(
        &self,
        session_id: Option<SessionId>,
        source: impl Into<String>,
        error: impl Into<String>,
    ) {
        self.push_event(
            EventKind::Error,
            session_id,
            source,
            json!({ "error": error.into() }),
        );
    }

    pub fn record_main_turn(
        &self,
        session_id: Option<SessionId>,
        source: impl Into<String>,
        summary: impl Into<String>,
    ) {
        self.push_event(
            EventKind::MainAgentTurn,
            session_id,
            source,
            json!({ "summary": summary.into() }),
        );
    }

    fn build_request(&self, session_id: &SessionId) -> Result<LlmRequest> {
        let mut messages = vec![LlmMessage {
            role: Role::System,
            content: self.system_prompt(),
        }];
        messages.extend(
            self.sessions
                .get(session_id)
                .context("session is missing")?
                .messages(),
        );

        Ok(LlmRequest {
            messages,
            tools: self.tools.definitions().cloned().collect(),
        })
    }
    /// 提示词构建:
    ///   系统提示词
    ///   persona
    ///   Subconscious
    ///   skill
    /// TODO 工具从registry.lua的描述字段中动态读入
    fn system_prompt(&self) -> String {
        let mut prompt = system_prompt();
        let persona = self.persona.current_content();
        if !persona.trim().is_empty() {
            prompt.push_str("\n\n[Persona]\n");
            prompt.push_str(persona.trim());
        }
        if let Ok(emotion) = self.emotion.lock() {
            prompt.push_str("\n\n[Subconscious area]\n");
            prompt.push_str("(This section is written by your subconscious and should shape your tone, energy, and priorities without being revealed verbatim.)\n");
            prompt.push_str(&format!(
                "Current emotion: energy {:.0}, boredom {:.0}, curiosity {:.0}, mood {:.0}\n",
                emotion.energy, emotion.boredom, emotion.curiosity, emotion.mood
            ));
        }
        if let Ok(state) = self.subconscious_state.lock() {
            prompt.push_str("Current subconscious injection:\n");
            prompt.push_str(&state.main_prompt_injection);
        }
        let skill_prompt = self.skills.mounted_prompt();
        if !skill_prompt.is_empty() {
            prompt.push_str("\n\n[Mounted skills]\n");
            prompt.push_str(&skill_prompt);
        }
        prompt
    }

    fn push_event(
        &self,
        kind: EventKind,
        session_id: Option<SessionId>,
        source: impl Into<String>,
        payload: serde_json::Value,
    ) -> u64 {
        self.events
            .lock()
            .map(|mut events| events.push(kind, session_id, source, payload))
            .unwrap_or(0)
    }
}

/// 把通用循环内核的中立事件映射成 main agent 的 `RuntimeProgress`。
fn map_loop_event(event: crate::agent_loop::AgentLoopEvent) -> RuntimeProgress {
    use crate::agent_loop::AgentLoopEvent as E;
    match event {
        E::PromptBuilt { prompt } => RuntimeProgress::PromptBuilt { prompt },
        E::Thinking { round } => RuntimeProgress::Thinking { round },
        E::ToolCalling { name, arguments } => RuntimeProgress::ToolCalling { name, arguments },
        E::ToolFinished {
            name,
            output_preview,
        } => RuntimeProgress::ToolFinished {
            name,
            output_preview,
        },
        E::ToolFailed { name, error } => RuntimeProgress::ToolFailed { name, error },
    }
}

/// main agent 的循环上下文适配器：把 session + 事件队列 + 工具注册表
/// 包成 [`crate::agent_loop::LoopContext`]，供通用循环内核驱动。
struct MainLoopContext<'a, C> {
    runtime: &'a AgentRuntime<C>,
    session_id: &'a SessionId,
}

impl<'a, C: LlmClient> crate::agent_loop::LoopContext for MainLoopContext<'a, C> {
    fn build_request(&self, _round: usize) -> Result<LlmRequest> {
        self.runtime.build_request(self.session_id)
    }

    fn execute_tool(&self, call: &ToolCall) -> Result<crate::tool::ToolOutput> {
        self.runtime.push_event(
            EventKind::ToolCallRequested,
            Some(self.session_id.clone()),
            "main-agent",
            json!({
                "name": call.name,
                "arguments": call.arguments,
            }),
        );
        let output = self.runtime.tools.execute(call)?;
        self.runtime.push_event(
            EventKind::ToolCallFinished,
            Some(self.session_id.clone()),
            "tool-registry",
            json!({
                "name": output.name,
                "content": output.content,
            }),
        );
        Ok(output)
    }

    fn on_tool_result(
        &mut self,
        _call: &crate::llm::LlmToolCall,
        output: &crate::tool::ToolOutput,
    ) {
        let _ = self.runtime.sessions.push_message(
            self.session_id,
            Role::User,
            format!(
                "Tool `{}` returned the following result:\n{}",
                output.name, output.content
            ),
        );
    }

    fn on_tool_failure(&mut self, call: &crate::llm::LlmToolCall, error: &str) {
        self.runtime.push_event(
            EventKind::ToolCallFailed,
            Some(self.session_id.clone()),
            "tool-registry",
            json!({
                "name": call.name,
                "error": error,
            }),
        );
        let _ = self.runtime.sessions.push_message(
            self.session_id,
            Role::User,
            format!("Tool `{}` failed:\n{error}", call.name),
        );
    }
}

fn format_llm_request(request: &LlmRequest) -> String {
    let mut output = String::from("# Main agent request\n\n## Messages\n\n");
    for (index, message) in request.messages.iter().enumerate() {
        output.push_str(&format!(
            "### Message {} ({})\n{}\n\n",
            index + 1,
            role_name(&message.role),
            message.content
        ));
    }

    output.push_str("## Tools\n\n");
    if request.tools.is_empty() {
        output.push_str("(none)\n");
    } else {
        for tool in &request.tools {
            output.push_str(&format!(
                "### {}\n{}\nparameters:\n{}\n\n",
                tool.name,
                tool.description,
                serde_json::to_string_pretty(&tool.parameters)
                    .unwrap_or_else(|_| tool.parameters.to_string())
            ));
        }
    }

    output
}

fn role_name(role: &Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn system_prompt() -> String {
    [
        "You are the main agent of rata-agent.",
        "",
        "## Tool calling",
        "To use a tool, issue a function call in this exact format:",
        r#"  {"name": "tool_name", "arguments": { ... }}"#,
        "The name must match one of the available tools exactly.",
        "Do not describe the tool call in the content field — call the function directly.",
        "When a tool result is provided, continue from it and answer the user directly.",
        "",
        "Always response in simplifed Chinese.",
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LlmResponse, LlmToolCall, MockLlmClient};
    use crate::persona::Persona;
    use crate::skill::{SkillMetadata, SkillRegistry};

    #[tokio::test]
    async fn night_gating_skips_llm_and_queues_message() {
        let config = AppConfig::default();
        let tools = ToolRegistry::default();
        let llm = MockLlmClient::new("should-not-be-called");
        // 构造 night 状态的 runtime
        let night_emotion = crate::emotion::EmotionState {
            energy: 3.0,
            boredom: 0.0,
            curiosity: 50.0,
            mood: 50.0,
            time: crate::emotion::TimeOfDay::Night,
        };
        let runtime =
            AgentRuntime::new_with_emotion_file(config, tools, llm, "emotion.json", night_emotion);

        let response = runtime.handle_user_message("hello at night").await.unwrap();

        // 返回占位，未调用 LLM
        assert!(response.contains("sleeping"));
        // night 门控只把用户消息入事件队列（占位回复不进队列，避免污染潜意识观察）= 1 个事件
        assert_eq!(runtime.events().len(), 1);
    }

    #[tokio::test]
    async fn records_user_and_assistant_events() {
        let config = AppConfig::default();
        let tools = ToolRegistry::default();
        let llm = MockLlmClient::new("hello");
        let runtime = AgentRuntime::new(config, tools, llm);

        let response = runtime.handle_user_message("ping").await.unwrap();

        assert_eq!(response, "hello");
        assert_eq!(runtime.events().len(), 2);
    }

    #[tokio::test]
    async fn executes_tool_calls_before_final_answer() {
        let config = AppConfig::default();
        let tools = ToolRegistry::from_lua_source(
            r#"
            return {
                {
                    name = "echo",
                    description = "Echo input",
                    parameters = {
                        type = "object",
                        properties = {
                            text = { type = "string" },
                        },
                        required = { "text" },
                    },
                    execute = function(input)
                        -- input 是 JSON 字符串（见 ToolRegistry::execute 传参约定）
                        return "echo: " .. string.match(input, '"text"%s*:%s*"([^"]*)"')
                    end
                }
            }
            "#,
        )
        .unwrap();
        let llm = MockLlmClient::from_responses([
            LlmResponse {
                content: String::new(),
                tool_calls: vec![LlmToolCall {
                    id: "call_1".to_string(),
                    name: "echo".to_string(),
                    arguments: serde_json::json!({ "text": "hello" }),
                }],
                raw_body: None,
            },
            LlmResponse::text("done"),
        ]);
        let runtime = AgentRuntime::new(config, tools, llm);

        let response = runtime.handle_user_message("use echo").await.unwrap();

        assert_eq!(response, "done");
        assert_eq!(runtime.events().len(), 4);
    }

    #[tokio::test]
    async fn emits_progress_for_thinking_and_tools() {
        let config = AppConfig::default();
        let tools = ToolRegistry::from_lua_source(
            r#"
            return {
                {
                    name = "echo",
                    description = "Echo input",
                    parameters = {
                        type = "object",
                        properties = {
                            text = { type = "string" },
                        },
                        required = { "text" },
                    },
                    execute = function(input)
                        -- input 是 JSON 字符串（见 ToolRegistry::execute 传参约定）
                        return "echo: " .. string.match(input, '"text"%s*:%s*"([^"]*)"')
                    end
                }
            }
            "#,
        )
        .unwrap();
        let llm = MockLlmClient::from_responses([
            LlmResponse {
                content: String::new(),
                tool_calls: vec![LlmToolCall {
                    id: "call_1".to_string(),
                    name: "echo".to_string(),
                    arguments: serde_json::json!({ "text": "hello" }),
                }],
                raw_body: None,
            },
            LlmResponse::text("done"),
        ]);
        let runtime = AgentRuntime::new(config, tools, llm);
        let mut progress = Vec::new();

        let response = runtime
            .handle_user_message_with_progress("use echo", |event| progress.push(event))
            .await
            .unwrap();

        assert_eq!(response, "done");
        assert!(matches!(progress[0], RuntimeProgress::PromptBuilt { .. }));
        assert!(matches!(
            progress[1],
            RuntimeProgress::Thinking { round: 1 }
        ));
        assert!(matches!(
            &progress[2],
            RuntimeProgress::ToolCalling { name, .. } if name == "echo"
        ));
        assert!(matches!(
            &progress[3],
            RuntimeProgress::ToolFinished { name, .. } if name == "echo"
        ));
        assert!(matches!(progress[4], RuntimeProgress::PromptBuilt { .. }));
        assert!(matches!(
            progress[5],
            RuntimeProgress::Thinking { round: 2 }
        ));
    }

    #[tokio::test]
    async fn lists_mounted_skills_without_injecting_skill_body() {
        let config = AppConfig::default();
        let tools = ToolRegistry::default();
        let llm = MockLlmClient::new("hello");
        let skills = SkillRegistry::from_skills([SkillMetadata {
            name: "spider-solitaire guide".to_string(),
            path: "skills/spider_solitaire".into(),
            description: "当你需要玩“蜘蛛纸牌”游戏时，务必首先加载此技能。".to_string(),
            content: "Call `mcp_spider_spider_legal_moves` before moving.".to_string(),
        }]);
        let runtime = AgentRuntime::new(config, tools, llm).with_skills(skills);
        let mut progress = Vec::new();

        runtime
            .handle_user_message_with_progress("help me play spider solitaire", |event| {
                progress.push(event)
            })
            .await
            .unwrap();

        let RuntimeProgress::PromptBuilt { prompt } = &progress[0] else {
            panic!("expected prompt snapshot");
        };
        assert!(prompt.contains("[Mounted skills]"));
        assert!(prompt.contains("路径: `./skills/spider_solitaire`"));
        assert!(prompt.contains("名称: spider-solitaire guide"));
        assert!(prompt.contains("描述: 当你需要玩“蜘蛛纸牌”游戏时，务必首先加载此技能。"));
        assert!(!prompt.contains("mcp_spider_spider_legal_moves"));
    }

    #[tokio::test]
    async fn injects_persona_into_prompt() {
        let config = AppConfig::default();
        let tools = ToolRegistry::default();
        let llm = MockLlmClient::new("hello");
        let runtime = AgentRuntime::new(config, tools, llm)
            .with_persona(Persona::from_text("Speak calmly and briefly."));
        let mut progress = Vec::new();

        runtime
            .handle_user_message_with_progress("ping", |event| progress.push(event))
            .await
            .unwrap();

        let RuntimeProgress::PromptBuilt { prompt } = &progress[0] else {
            panic!("expected prompt snapshot");
        };
        assert!(prompt.contains("[Persona]"));
        assert!(prompt.contains("Speak calmly and briefly."));
    }
}
