use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, Result as AnyhowResult, bail};
use serde_json::Value as JsonValue;

use crate::emotion::{EmotionState, SharedEmotion, TimeOfDay};
use crate::event::{Event, EventKind, SharedEventQueue};
#[cfg(test)]
use crate::event::EventQueue;
use crate::llm::{LlmClient, Role};
#[cfg(test)]
use crate::session::SessionId;
use crate::tool::{NativeTool, ToolDefinition};

pub type SharedSubconsciousState = Arc<Mutex<SubconsciousState>>;

#[derive(Debug, Clone, PartialEq)]
pub struct SubconsciousState {
    pub main_prompt_injection: String,
}

impl Default for SubconsciousState {
    fn default() -> Self {
        Self {
            main_prompt_injection: "No subconscious adjustment yet.".to_string(),
        }
    }
}

/// 构造潜意识的原生状态工具集。
///
/// 这些工具操作 Rust 共享状态（情绪、注入、昼夜节律），无法用纯 Lua 实现，
/// 因此作为 `NativeTool` 注册进潜意识的 ToolRegistry。每个工具的 handler 闭包
/// 捕获对应共享状态的 `Arc` clone。
///
/// 返回的工具：
/// - `inject_prompt(text)`：写入 `SubconsciousState.main_prompt_injection`，供主 Agent 下一轮读取。
/// - `set_emotion(energy, boredom, curiosity, mood)`：覆盖情绪四元组（各 clamp 到 0..=100）。
/// - `set_time(time)`：切换昼夜节律。sleep（day→night）要求 `energy < 5`，否则失败回灌。
///   成功后把 emotion.json 落盘。
pub fn build_subconscious_tools(
    emotion: SharedEmotion,
    state: SharedSubconsciousState,
    emotion_path: Option<PathBuf>,
) -> Vec<NativeTool> {
    let mut tools = Vec::new();

    // inject_prompt：写注入文本
    let state_for_inject = state.clone();
    tools.push(NativeTool {
        definition: ToolDefinition {
            name: "inject_prompt".to_string(),
            description: "Inject a prompt into the main agent's system prompt for its next turn. \
                          Use this to shape the main agent's tone, energy, and priorities."
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "The injection text. Keep it subjective and concise."
                    }
                },
                "required": ["text"]
            }),
        },
        handler: Arc::new(move |args: &JsonValue| {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .context("inject_prompt requires `text` (string)")?;
            let mut s = state_for_inject
                .lock()
                .map_err(|e| anyhow::anyhow!("subconscious state lock poisoned: {e}"))?;
            s.main_prompt_injection = text.to_string();
            Ok(format!("injected: {text}"))
        }),
    });

    // set_emotion：覆盖情绪四元组
    let emotion_for_emotion = emotion.clone();
    tools.push(NativeTool {
        definition: ToolDefinition {
            name: "set_emotion".to_string(),
            description: "Set the four emotion fields (energy, boredom, curiosity, mood), \
                          each a number 0..=100. Changes should be gradual, not violent."
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "energy": { "type": "number", "description": "0..=100" },
                    "boredom": { "type": "number", "description": "0..=100" },
                    "curiosity": { "type": "number", "description": "0..=100" },
                    "mood": { "type": "number", "description": "0..=100, 0 unhappy 100 happy" }
                },
                "required": ["energy", "boredom", "curiosity", "mood"]
            }),
        },
        handler: Arc::new(move |args: &JsonValue| {
            let mut em = emotion_for_emotion
                .lock()
                .map_err(|e| anyhow::anyhow!("emotion lock poisoned: {e}"))?;
            em.energy = f32_arg(args, "energy")?;
            em.boredom = f32_arg(args, "boredom")?;
            em.curiosity = f32_arg(args, "curiosity")?;
            em.mood = f32_arg(args, "mood")?;
            *em = em.normalized();
            Ok(format!(
                "emotion set: energy {:.0}, boredom {:.0}, curiosity {:.0}, mood {:.0}",
                em.energy, em.boredom, em.curiosity, em.mood
            ))
        }),
    });

    // set_time：切换昼夜节律（sleep / wake），sleep 需 energy < 5
    let emotion_for_time = emotion.clone();
    let state_for_time = state.clone();
    tools.push(NativeTool {
        definition: ToolDefinition {
            name: "set_time".to_string(),
            description: "Switch the day/night rhythm. `time` is \"night\" (sleep) or \"day\" (wake). \
                          sleep (day->night) is only allowed when energy < 5, otherwise it fails. \
                          Call with \"day\" after night memory consolidation finishes to wake up."
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "time": { "type": "string", "enum": ["day", "night"] }
                },
                "required": ["time"]
            }),
        },
        handler: Arc::new(move |args: &JsonValue| {
            let time = args
                .get("time")
                .and_then(|v| v.as_str())
                .context("set_time requires `time` (\"day\" or \"night\")")?;
            let target = match time {
                "day" => TimeOfDay::Day,
                "night" => TimeOfDay::Night,
                other => bail!("set_time.time must be \"day\" or \"night\", got {other:?}"),
            };

            let mut em = emotion_for_time
                .lock()
                .map_err(|e| anyhow::anyhow!("emotion lock poisoned: {e}"))?;
            let current = em.time;

            // sleep (day -> night) 需要 energy < 5，硬约束由 Rust 强制
            if target == TimeOfDay::Night && current == TimeOfDay::Day && em.energy >= 5.0 {
                bail!(
                    "cannot sleep yet: energy is {:.0}, must drop below 5 before sleeping",
                    em.energy
                );
            }

            em.time = target;
            let snapshot = *em;
            drop(em);

            // 落盘 emotion.json（含 time）
            if let Some(path) = &emotion_path {
                snapshot.save_json_file(path).with_context(|| {
                    format!("failed to save emotion.json at set_time -> {time}")
                })?;
            }

            // night 进入时清空潜意识注入，避免 day 的旧注入残留
            if target == TimeOfDay::Night {
                if let Ok(mut s) = state_for_time.lock() {
                    s.main_prompt_injection =
                        "(sleeping: subconscious is consolidating memory, no injection.)"
                            .to_string();
                }
            }

            Ok(format!("time set to {time}"))
        }),
    });

    tools
}

/// 从 JSON 参数里取一个 0..=100 的 f32 字段。
fn f32_arg(args: &JsonValue, key: &str) -> Result<f32> {
    let value = args
        .get(key)
        .and_then(|v| v.as_f64())
        .with_context(|| format!("set_emotion requires `{key}` (number)"))?;
    Ok(value as f32)
}

#[derive(Debug, Clone, Default)]
pub struct SubconsciousAgent {
    tick_count: u64,
    last_observation: Option<String>,
}

impl SubconsciousAgent {
    pub fn new() -> Self {
        Self {
            tick_count: 0,
            last_observation: None,
        }
    }

    /// observe 行为
    pub fn observe(
        &mut self,
        observation: SubconsciousObservation,
        emotion: &SharedEmotion,
    ) -> BedroomEntry {
        let summary = observation.summary();
        self.last_observation = Some(summary.clone());
        let mut em = emotion.lock().unwrap_or_else(|e| e.into_inner());
        let behavior = match observation {
            SubconsciousObservation::UserMessage(_) => {
                em.energy = (em.energy + 2.0).min(100.0);
                em.curiosity = (em.curiosity + 2.0).min(100.0);
                em.boredom = (em.boredom - 2.0).max(0.0);
                em.mood = (em.mood + 3.0).min(100.0);
                "opened attention toward the user message"
            }
            SubconsciousObservation::AssistantMessage(_) => {
                em.energy = (em.energy - 3.0).max(0.0);
                "letting the surface answer cool down"
            }
            SubconsciousObservation::Progress(_) => {
                em.energy = (em.energy - 1.0).min(100.0);
                "watching tool and reasoning activity"
            }
            SubconsciousObservation::MainAgentTurn(_) => {
                em.energy = (em.energy - 3.0).max(0.0);
                "reviewing the main agent's completed behavior"
            }
            SubconsciousObservation::Error(_) => {
                em.mood = (em.mood - 5.0).max(0.0);
                "raising alert level for the next turn"
            }
        };
        *em = em.normalized();

        BedroomEntry {
            title: "observation".to_string(),
            body: format!(
                "observation: {summary}\nenergy: {:.0}, boredom: {:.0}, curiosity: {:.0}, mood: {:.0}\nbehavior: {behavior}",
                em.energy, em.boredom, em.curiosity, em.mood
            ),
        }
    }

    pub fn tick(&mut self, emotion: &SharedEmotion) -> BedroomEntry {
        self.tick_count += 1;
        let mut em = emotion.lock().unwrap_or_else(|e| e.into_inner());
        em.energy = 50.0 + (em.energy - 50.0) * 0.92;
        *em = em.normalized();
        let recent = self
            .last_observation
            .as_deref()
            .unwrap_or("no recent surface activity");
        BedroomEntry {
            title: format!("heartbeat {}", self.tick_count),
            body: format!(
                "bedroom loop is awake\nenergy: {:.0}, boredom: {:.0}, curiosity: {:.0}, mood: {:.0}\nrecent: {}\nbehavior: passive scan, no surface injection yet",
                em.energy, em.boredom, em.curiosity, em.mood, recent
            ),
        }
    }
}

/// 潜意识短期记忆：跨循环累积的对话历史，复用 main agent 的 ShortTermMemory。
///
/// 每轮循环：事件队列读到的 observation 作为 user 消息推入，LLM 回复与工具结果
/// 也推入，下一轮构造请求时作为历史拼进 context。
pub type SubconsciousMemory = crate::memory::ShortTermMemory;

/// 潜意识工具循环的上下文适配器，把短期记忆 + ToolRegistry 包成 [`LoopContext`]。
struct SubconsciousLoopContext<'a> {
    memory: &'a mut SubconsciousMemory,
    tools: &'a crate::tool::ToolRegistry,
    system_prompt: String,
}

impl<'a> crate::agent_loop::LoopContext for SubconsciousLoopContext<'a> {
    fn build_request(&self, _round: usize) -> Result<crate::llm::LlmRequest> {
        let mut messages = vec![crate::llm::LlmMessage {
            role: Role::System,
            content: self.system_prompt.clone(),
        }];
        messages.extend(self.memory.messages().cloned());
        Ok(crate::llm::LlmRequest {
            messages,
            tools: self.tools.definitions().cloned().collect(),
        })
    }

    fn execute_tool(&self, call: &crate::tool::ToolCall) -> Result<crate::tool::ToolOutput> {
        self.tools.execute(call)
    }

    fn on_tool_result(
        &mut self,
        _call: &crate::llm::LlmToolCall,
        output: &crate::tool::ToolOutput,
    ) {
        self.memory.push(
            Role::User,
            format!("Tool `{}` returned:\n{}", output.name, output.content),
        );
    }

    fn on_tool_failure(&mut self, call: &crate::llm::LlmToolCall, error: &str) {
        self.memory.push(
            Role::User,
            format!("Tool `{}` failed:\n{error}", call.name),
        );
    }
}

/// day 模式的潜意识系统提示词。
///
/// 指导潜意识观察事件、用 set_emotion/inject_prompt 工具调整状态。
/// 后续可改为从 skills/ 下的 skill 文件读取。
fn subconscious_day_prompt(emotion: &EmotionState) -> String {
    [
        "You are rata-agent's subconscious agent running in DAY mode.",
        "You do not talk to the user directly.",
        "You read recent events from the queue (provided as user messages) and adjust the main agent's internal state using tools.",
        "Available tools let you set emotion (set_emotion), inject a prompt into the main agent (inject_prompt), and switch to night (set_time).",
        &format!(
            "Current emotion: energy {:.0}, boredom {:.0}, curiosity {:.0}, mood {:.0}.",
            emotion.energy, emotion.boredom, emotion.curiosity, emotion.mood
        ),
        "Rules:",
        "- Emotion changes should be gradual, not violent.",
        "- Keep injections subjective and concise.",
        "- You may sleep (set_time to night) only when energy drops below 5; otherwise keep observing.",
        "- When you have nothing to adjust, respond with a short note and stop calling tools.",
    ]
    .join("\n")
}

/// night 模式的潜意识系统提示词。
///
/// 指导潜意识把 day 阶段累积的事件固化成文件型长期记忆，完成后调用 set_time 唤醒。
/// 完整四步工作流后续写在 skills/memory/SKILL.md，这里给出核心指引。
fn subconscious_night_prompt() -> String {
    [
        "You are rata-agent's subconscious agent running in NIGHT mode.",
        "You are consolidating the day's events into file-based long-term memory under the memory/ directory.",
        "Use run_shell_command to scan, read, write, and organize memory files.",
        "Workflow:",
        "1. Scan the existing memory/ directory to understand current structure and content.",
        "2. Summarize the day's events into meaningful facts/incidents (do not copy raw dialogue).",
        "3. Write each item into the appropriate file (by topic/type), appending, not overwriting.",
        "4. Tidy up: merge redundancy, fix structure, keep memory convergent.",
        "When consolidation is complete, call set_time with \"day\" to wake up.",
        "Do not call inject_prompt or set_emotion during night unless necessary.",
    ]
    .join("\n")
}

/// 渲染潜意识请求快照，供 UI 的 bedroom 面板展示。
fn format_subconscious_request(request: &crate::llm::LlmRequest) -> String {
    let mut out = String::from("# Subconscious request\n\n## Messages\n\n");
    for (i, m) in request.messages.iter().enumerate() {
        out.push_str(&format!("### {} ({})\n{}\n\n", i + 1, role_name(&m.role), m.content));
    }
    out.push_str("## Tools\n\n");
    if request.tools.is_empty() {
        out.push_str("(none)\n");
    } else {
        for t in &request.tools {
            out.push_str(&format!("### {}\n{}\n\n", t.name, t.description));
        }
    }
    out
}

fn role_name(role: &Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// 潜意识主循环（工具循环范式）。
///
/// 与 main agent 同构：增量读事件队列作为输入，写入潜意识短期记忆，按当前 `time`
/// 加载对应 skill 作系统提示词，用通用 [`crate::agent_loop::run_tool_loop`] 跑
/// OpenAI function calling 工具循环（工具来自 `tools`：inner.lua 的 shell 工具 +
/// 原生状态工具 inject_prompt/set_emotion/set_time）。
///
/// 一个全局共享的事件队列、情绪状态、潜意识注入状态。
/// 潜意识 day/night 的系统提示词正文（从 skill 文件读取）。
///
/// day 正文后会被循环追加当前情绪数值；night 正文原样使用。
#[derive(Debug, Clone)]
pub struct SubconsciousPrompts {
    pub day: String,
    pub night: String,
}

/// 从 `skills/` 目录加载潜意识的 day/night skill 全文。
/// 取不到时 fallback 到内嵌提示词，保证健壮。
pub fn load_subconscious_prompts(skills: &crate::skill::SkillRegistry) -> SubconsciousPrompts {
    let day = skills
        .content_by_name("subconscious-day")
        .map(|s| s.to_string())
        .unwrap_or_else(|| subconscious_day_prompt(&EmotionState::default()));
    let night = skills
        .content_by_name("subconscious-night")
        .map(|s| s.to_string())
        .unwrap_or_else(|| subconscious_night_prompt());
    SubconsciousPrompts { day, night }
}

pub fn run_subconscious_loop(
    events: SharedEventQueue,
    interval: Duration,
    llm: impl LlmClient,
    emotion: SharedEmotion,
    shared_state: SharedSubconsciousState,
    emotion_path: Option<PathBuf>,
    tools: crate::tool::ToolRegistry,
    short_term_max_messages: usize,
    prompts: SubconsciousPrompts,
    mut emit_entry: impl FnMut(BedroomEntry) -> bool,
) {
    let mut agent = SubconsciousAgent::new();
    let executor = match tokio::runtime::Runtime::new() {
        Ok(executor) => executor,
        Err(error) => {
            let _ = emit_entry(BedroomEntry {
                title: "subconscious error".to_string(),
                body: format!("failed to create bedroom runtime: {error}"),
            });
            return;
        }
    };
    let mut memory = SubconsciousMemory::new(short_term_max_messages);
    let mut last_seen_event_id = None;
    let mut last_tick = std::time::Instant::now();
    let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // day 阶段全量缓存所有 session 的历史事件，供 night 固化使用（无上限，区别于 memory）。
    let mut day_events: Vec<Event> = Vec::new();
    // night 开始时的水位线（潜意识已读到的最后 event id），wake 后据此清理队列旧事件。
    let mut night_waterline: Option<u64> = None;
    // 跟踪上一轮的 time，用于检测 day<->night 跳变并执行副作用。
    let mut prev_time = emotion.lock().map(|em| em.time).unwrap_or_default();

    let mut initial_tick = agent.tick(&emotion);
    if let Err(error) = sync_emotion_state(&emotion, &emotion_path) {
        initial_tick
            .body
            .push_str(&format!("\nemotion.json: failed to save: {error}"));
    }
    if !emit_entry(initial_tick) {
        return;
    }

    loop {
        let time = emotion.lock().map(|em| em.time).unwrap_or_default();

        // 检测昼夜跳变，执行副作用（set_time 工具只改 time，副作用集中在此）。
        if time != prev_time {
            match (prev_time, time) {
                (crate::emotion::TimeOfDay::Day, crate::emotion::TimeOfDay::Night) => {
                    // day -> night：记水位线，把 day_events 的完整 summary 灌进 memory。
                    night_waterline = last_seen_event_id;
                    let digest = day_events
                        .iter()
                        .filter_map(SubconsciousObservation::from_event)
                        .map(|o| format!("- {}", o.summary()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !digest.is_empty() {
                        memory.push(
                            Role::User,
                            format!("Day's events to consolidate:\n{digest}"),
                        );
                    }
                    let _ = emit_entry(BedroomEntry {
                        title: "falling asleep".to_string(),
                        body: format!(
                            "night begins; waterline={:?}; {} events buffered",
                            night_waterline,
                            day_events.len()
                        ),
                    });
                }
                (crate::emotion::TimeOfDay::Night, crate::emotion::TimeOfDay::Day) => {
                    // night -> day (wake)：清 day_events 缓存，按水位线清队列旧事件。
                    let cleared = day_events.len();
                    day_events.clear();
                    if let Some(threshold) = night_waterline {
                        if let Ok(mut queue) = events.lock() {
                            queue.retain_after(threshold);
                        }
                    }
                    night_waterline = None;
                    let _ = emit_entry(BedroomEntry {
                        title: "waking up".to_string(),
                        body: format!("day resumes; cleared {cleared} buffered events"),
                    });
                }
                _ => {}
            }
            prev_time = time;
        }

        // 增量拉事件。
        let new_events = events
            .lock()
            .map(|events| events.events_after(last_seen_event_id))
            .unwrap_or_default();

        if !new_events.is_empty() {
            for event in new_events {
                last_seen_event_id = Some(event.id);
                // night 门控：新事件只入队缓存，不消费（不推 memory、不 observe），留到下个 day。
                if time == crate::emotion::TimeOfDay::Night {
                    continue;
                }
                day_events.push(event.clone());
                let Some(observation) = SubconsciousObservation::from_event(&event) else {
                    continue;
                };
                memory.push(Role::User, observation.summary());
                let mut entry = agent.observe(observation, &emotion);
                if let Err(error) = sync_emotion_state(&emotion, &emotion_path) {
                    entry
                        .body
                        .push_str(&format!("\nemotion.json: failed to save: {error}"));
                }
                if !emit_entry(entry) {
                    return;
                }
            }
            continue;
        }

        // 未到周期：等待
        if last_tick.elapsed() < interval {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        last_tick = std::time::Instant::now();

        // day 模式下若短期记忆为空，跳过本轮 LLM 调用。
        // night 模式下若 memory 为空（无 day 素材可固化），也跳过。
        if memory.is_empty() {
            continue;
        }

        let system_prompt = match time {
            crate::emotion::TimeOfDay::Day => {
                let em = emotion.lock().map(|em| *em).unwrap_or_default();
                // day skill 正文 + 当前情绪数值
                format!(
                    "{}\n\nCurrent emotion: energy {:.0}, boredom {:.0}, curiosity {:.0}, mood {:.0}.",
                    prompts.day, em.energy, em.boredom, em.curiosity, em.mood
                )
            }
            crate::emotion::TimeOfDay::Night => prompts.night.clone(),
        };

        let ctx = SubconsciousLoopContext {
            memory: &mut memory,
            tools: &tools,
            system_prompt,
        };
        cancel_flag.store(false, std::sync::atomic::Ordering::SeqCst);
        let result = executor.block_on(crate::agent_loop::run_tool_loop(
            &llm,
            ctx,
            &cancel_flag,
            |_| {}, // 潜意识进度暂不外发，靠最终 entry 展示
            format_subconscious_request,
        ));

        match result {
            Ok(answer) => {
                memory.push(Role::Assistant, answer.clone());
                let entry = BedroomEntry {
                    title: format!("subconscious {} turn", time_label(time)),
                    body: answer,
                };
                if !emit_entry(entry) {
                    return;
                }
            }
            Err(error) => {
                if !emit_entry(BedroomEntry {
                    title: "subconscious turn failed".to_string(),
                    body: format!("error: {error}"),
                }) {
                    return;
                }
            }
        }

        let _ = shared_state; // shared_state 由原生工具 inject_prompt 直接操作，这里保留参数以备扩展
    }
}

fn time_label(time: crate::emotion::TimeOfDay) -> &'static str {
    match time {
        crate::emotion::TimeOfDay::Day => "day",
        crate::emotion::TimeOfDay::Night => "night",
    }
}

fn sync_emotion_state(emotion: &SharedEmotion, emotion_path: &Option<PathBuf>) -> AnyhowResult<()> {
    let normalized = {
        let mut em = emotion.lock().unwrap_or_else(|e| e.into_inner());
        *em = em.normalized();
        *em
    };
    if let Some(path) = emotion_path {
        normalized.save_json_file(path)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubconsciousObservation {
    UserMessage(String),
    AssistantMessage(String),
    Progress(String),
    MainAgentTurn(String),
    Error(String),
}

impl SubconsciousObservation {
    pub fn from_event(event: &Event) -> Option<Self> {
        let session = event
            .session_id
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or("global");
        let source = event.source.as_str();
        match event.kind {
            EventKind::UserMessage => Some(Self::UserMessage(format!(
                "[session:{session}] {}",
                payload_string(&event.payload, "content").unwrap_or_default()
            ))),
            EventKind::AssistantMessage => Some(Self::AssistantMessage(format!(
                "[session:{session}] {}",
                payload_string(&event.payload, "content").unwrap_or_default()
            ))),
            EventKind::ToolCallRequested => Some(Self::Progress(format!(
                "[session:{session}] {source} requested tool `{}` arguments: {}",
                payload_string(&event.payload, "name").unwrap_or_default(),
                event
                    .payload
                    .get("arguments")
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "{}".to_string())
            ))),
            EventKind::ToolCallFinished => Some(Self::Progress(format!(
                "[session:{session}] tool `{}` finished: {}",
                payload_string(&event.payload, "name").unwrap_or_default(),
                preview(
                    payload_string(&event.payload, "content")
                        .unwrap_or_default()
                        .as_str(),
                    240,
                )
            ))),
            EventKind::ToolCallFailed => Some(Self::Error(format!(
                "[session:{session}] tool `{}` failed: {}",
                payload_string(&event.payload, "name").unwrap_or_default(),
                payload_string(&event.payload, "error").unwrap_or_default()
            ))),
            EventKind::MainAgentTurn => Some(Self::MainAgentTurn(format!(
                "[session:{session}] {}",
                payload_string(&event.payload, "summary").unwrap_or_default()
            ))),
            EventKind::Error => Some(Self::Error(format!(
                "[session:{session}] {}",
                payload_string(&event.payload, "error").unwrap_or_default()
            ))),
            EventKind::Heartbeat => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::UserMessage(value) => format!("user said: {}", preview(value, 160)),
            Self::AssistantMessage(value) => {
                format!("main agent answered: {}", preview(value, 160))
            }
            Self::Progress(value) => format!("surface process: {}", preview(value, 160)),
            Self::MainAgentTurn(value) => format!("main agent turn ended: {}", preview(value, 240)),
            Self::Error(value) => format!("surface error: {}", preview(value, 160)),
        }
    }
}

fn payload_string(payload: &serde_json::Value, key: &str) -> Option<String> {
    payload.get(key).and_then(|value| {
        value
            .as_str()
            .map(ToString::to_string)
            .or_else(|| Some(value.to_string()))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BedroomEntry {
    pub title: String,
    pub body: String,
}

fn preview(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let preview = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_emotion() -> SharedEmotion {
        Arc::new(Mutex::new(EmotionState::default()))
    }

    fn test_state() -> SharedSubconsciousState {
        Arc::new(Mutex::new(SubconsciousState::default()))
    }

    #[test]
    fn loads_subconscious_prompts_from_skills_dir() {
        let registry = crate::skill::SkillRegistry::load_from_dir("skills").unwrap();
        let prompts = load_subconscious_prompts(&registry);

        // day/night skill 全文应被读到（含各自标志性内容）
        assert!(prompts.day.contains("Day Mode"));
        assert!(prompts.night.contains("Night Mode"));
        assert!(prompts.night.contains("memory/"));
    }

    #[test]
    fn load_prompts_falls_back_when_skill_missing() {
        // 空 SkillRegistry 时 fallback 到内嵌提示词，不 panic
        let prompts = load_subconscious_prompts(&crate::skill::SkillRegistry::default());
        assert!(!prompts.day.is_empty());
        assert!(!prompts.night.is_empty());
    }

    #[test]
    fn inject_prompt_writes_to_subconscious_state() {
        let emotion = test_emotion();
        let state = test_state();
        let tools = build_subconscious_tools(emotion, state.clone(), None);
        let inject = tools.iter().find(|t| t.definition.name == "inject_prompt").unwrap();

        let out = (inject.handler)(&serde_json::json!({ "text": "be calm" })).unwrap();
        assert!(out.contains("injected: be calm"));

        let s = state.lock().unwrap();
        assert_eq!(s.main_prompt_injection, "be calm");
    }

    #[test]
    fn set_emotion_overwrites_and_clamps() {
        let emotion = test_emotion();
        let tools = build_subconscious_tools(emotion.clone(), test_state(), None);
        let set_em = tools.iter().find(|t| t.definition.name == "set_emotion").unwrap();

        (set_em.handler)(&serde_json::json!({
            "energy": 200.0, "boredom": -10.0, "curiosity": 30.0, "mood": 80.0
        }))
        .unwrap();

        let em = emotion.lock().unwrap();
        assert_eq!(em.energy, 100.0);
        assert_eq!(em.boredom, 0.0);
        assert_eq!(em.curiosity, 30.0);
        assert_eq!(em.mood, 80.0);
    }

    #[test]
    fn sleep_blocked_when_energy_too_high() {
        let emotion = test_emotion(); // energy=50 (default)
        let tools = build_subconscious_tools(emotion.clone(), test_state(), None);
        let set_time = tools.iter().find(|t| t.definition.name == "set_time").unwrap();

        let err = (set_time.handler)(&serde_json::json!({ "time": "night" })).unwrap_err();
        assert!(err.to_string().contains("cannot sleep yet"));
        // time 未改变
        assert_eq!(emotion.lock().unwrap().time, TimeOfDay::Day);
    }

    #[test]
    fn sleep_allowed_when_energy_low() {
        let emotion = test_emotion();
        {
            let mut em = emotion.lock().unwrap();
            em.energy = 3.0; // 低于 5
        }
        let tools = build_subconscious_tools(emotion.clone(), test_state(), None);
        let set_time = tools.iter().find(|t| t.definition.name == "set_time").unwrap();

        (set_time.handler)(&serde_json::json!({ "time": "night" })).unwrap();
        assert_eq!(emotion.lock().unwrap().time, TimeOfDay::Night);
    }

    #[test]
    fn wake_switches_back_to_day() {
        let emotion = test_emotion();
        {
            let mut em = emotion.lock().unwrap();
            em.time = TimeOfDay::Night;
        }
        let tools = build_subconscious_tools(emotion.clone(), test_state(), None);
        let set_time = tools.iter().find(|t| t.definition.name == "set_time").unwrap();

        (set_time.handler)(&serde_json::json!({ "time": "day" })).unwrap();
        assert_eq!(emotion.lock().unwrap().time, TimeOfDay::Day);
    }


    #[test]
    fn observe_updates_emotion_and_entry() {
        let emotion = test_emotion();
        let mut agent = SubconsciousAgent::default();

        let entry = agent.observe(
            SubconsciousObservation::UserMessage("hello".to_string()),
            &emotion,
        );

        let em = emotion.lock().unwrap();
        assert!(em.energy > 50.0);
        assert!(em.curiosity > 50.0);
        assert!(entry.body.contains("user said"));
        assert!(entry.body.contains("behavior: opened attention"));
    }

    #[test]
    fn converts_cross_session_events_to_observations() {
        let mut events = EventQueue::default();
        events.push(
            EventKind::UserMessage,
            Some(SessionId::new("web-session")),
            "network",
            serde_json::json!({ "content": "hello from web" }),
        );

        let event = events.snapshot().pop().unwrap();
        let observation = SubconsciousObservation::from_event(&event).unwrap();

        assert_eq!(
            observation.summary(),
            "user said: [session:web-session] hello from web"
        );
    }
}