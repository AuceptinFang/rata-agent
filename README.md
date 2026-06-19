# rata-agent

`rata-agent` 是一个基于 Rust、Lua 和 Ratatui 的本地终端 Agent 客户端实验项目。它的目标不是做一个完整的云端平台，而是提供一个容易理解、容易扩展、适合演示和实验的 Agent 运行时。

Hermes gateway 对接说明见 [HERMES.md](HERMES.md)；网络模式的 SSE 协议说明见 [SSE.md](SSE.md)。

项目关注两类能力：

- 基础 Agent 能力：persona、记忆、工具调用、子 Agent、MCP、skills、可测试的输入/输出接口，以及围绕 Agent 的 harness。
- 探索型能力：主动性 Agent、跨会话事件队列、情绪状态系统、主 Agent 与潜意识 Agent 的协同，以及**昼夜节律驱动的长期记忆固化**。

仓库目前处于早期阶段，但已有一层可编译、可运行的 Rust 骨架，并且 TUI 已接入完整的主 Agent 循环（含多轮工具调用）与潜意识循环。长期记忆的昼夜节律机制是接下来要实现的重点，详见「长期记忆与昼夜节律」一节。

## 设计边界

本项目计划实现：

- 终端 UI 客户端，基于 `ratatui` 和 `crossterm`。 ✔
- Rust 异步运行时，基于 `tokio`。 ✔
- Lua 配置和工具注册，基于 `mlua`（vendored Lua 5.4）。 ✔
- 可热加载的 persona、配置、工具注册表和情绪状态。（加载已实现，文件变更热加载尚未实现）
- 会话级短期记忆。 ✔
- 文件型长期记忆，由潜意识 Agent 在 night 阶段固化。 ✔
- 工具调用，包括 Lua 工具、MCP 工具和子 Agent 工具。（Lua ✔、MCP ✔、子 Agent 尚未实现）
- skills 加载机制。 ✔
- 主 Agent 与潜意识 Agent 的事件驱动协作模型。 ✔
- OpenAI 兼容的网络服务端（SSE）。 ✔
- 昼夜节律：`time` 状态驱动潜意识 Agent 在 day/night 两个行为模式间切换。 ✔

本项目不计划实现：

- 社交媒体连接。
- GUI 桌面应用。
- RAG。
- 沙箱。

## 当前功能状态

已经存在并接入：

- 一个可运行的 Ratatui 终端客户端，输入消息后会进入 runtime、调用模型并走完多轮工具调用闭环。模型调用在独立 worker 线程执行，UI 在此期间保持响应。
- 基础 Rust 工程配置。
- `llm-toolkit` 的 `essential` 层依赖，用于 LLM 输出 JSON / Markdown block 提取等边界工具。
- Lua `config.lua` 加载与校验（含 `model` / `memory` / `heartbeat` / `network` / `mcp` 字段）。
- 跨会话内存事件队列，支持按 id 增量拉取与按水位线截断（`retain_after`）。
- 用户输入 session 和 self heartbeat session 的预置骨架，session-based 短期记忆。
- OpenAI-compatible LLM client trait、HTTP client（`OAiClient`）和用于测试的 `MockLlmClient`。
- Lua `registry.lua` 工具定义读取和 `execute(input)` 执行。
- **通用 Agent 工具循环内核**（`agent_loop`）：`LoopContext` trait + `run_tool_loop`，主 Agent 与潜意识 Agent 共用同一套"构造请求→调 LLM→解析工具调用→执行→回灌→熔断→轮数上限"循环。
- 基础 AgentRuntime，可记录用户/助手/工具事件，调用注入的 LLM client，处理一轮或多轮工具调用，并对连续失败的工具做熔断。
- **MCP 客户端**：通过 stdio 连接 MCP server、发现工具、按 `mcp_{server}_{tool}` 前缀注册到统一 Tool Registry 并调用。`config.lua` 中配置的 MCP server 会在启动时接入。
- **原生工具支持**：`ToolRegistry` 支持 `NativeTool`（`Arc<dyn Fn>` 闭包），执行优先级 原生 > MCP > Lua。用于实现操作 Rust 共享状态的工具。
- **潜意识 Agent（Subconscious Agent）**：与主 Agent 同构的工具循环——增量读事件队列作为输入，写入潜意识短期记忆，按当前 `time` 加载对应 skill 作系统提示词，走 OpenAI function calling 工具循环。在 TUI 模式下由 `heartbeat.enabled` 控制是否启动。
- **情绪系统写入**：情绪状态（energy / boredom / curiosity / mood + `time` 节律）由潜意识 Agent 通过 `set_emotion`/`set_time` 原生工具修改并实时写回 `emotion.json`，Main Agent 在构造 prompt 时读取当前情绪。
- **昼夜节律与长期记忆固化**：`time` 字段（`Day`/`Night`）驱动潜意识在两个模式间切换。day 观察+调情绪+注入；night 把 day 累积的全量事件缓存整理成文件型长期记忆落盘到 `memory/`。`sleep`（energy<5 硬约束）/`wake` 由 `set_time` 工具驱动，night 期间事件队列不消费、主 Agent 只接收消息不调 LLM，wake 后清缓存+水位线清队列。
- **网络服务端**：暴露 OpenAI 兼容的 SSE 端点 `POST /v1/chat/completions`。`--network` 模式下作为纯 server 运行；TUI 模式下在后台线程同时监听。
- **skills 加载**：扫描 `skills/` 下的 `SKILL.md` / `DESCRIPTION.md`，解析 frontmatter。主 Agent 只挂索引（由模型按需 `cat` 读取）；潜意识在 day/night 阶段加载对应 skill 全文作系统提示词（`content_by_name`）。
- **persona 加载**：从 `persona.md` 读取 Main Agent 人格，注入系统提示词。
- 配置和状态入口文件：
  - `config.lua` / `registry.lua` / `inner.lua`（潜意识工具注册表）/ `emotion.json` / `persona.md`
- `skills/` 目录，含 `subconscious_day` / `subconscious_night` 等技能说明文档。
- 单元测试覆盖配置、工具定义与执行、原生工具优先级、短期记忆、通用工具循环、runtime 事件记录、工具调用闭环、情绪归一化、昼夜门控、水位线清理、潜意识状态工具、skill 加载等。

尚未实现或尚未接入：

- 配置、persona、registry、emotion 的文件变更热加载（自动监听重载）。`Persona` 提供了手动 `reload()`，但没有文件监听。
- 更完整的 OpenAI tool message 协议支持：当前工具结果以 `Role::User` 文本形式写回短期记忆，`LlmMessage` 也没有 `tool_call_id` / `name` 等结构化字段。
- 子 Agent 工具。
- heartbeat session 内的独立心跳对话轮次：`self-heartbeat` session 目前作为 heartbeat 事件的归属存在，潜意识循环基于全局事件队列运行，但不产生该 session 内的 LLM 对话。

## 技术栈

- Rust 2024 edition
- Tokio
- Ratatui + crossterm
- color-eyre（错误处理与 panic 钩子）
- mlua with vendored Lua 5.4
- Serde / serde_json
- reqwest / url（LLM HTTP 客户端与网络服务端）
- llm-toolkit essential（本地子 crate）
- Lua 配置与脚本；`tools/web_tools.py`（通过 `uv` 运行的 Tavily 搜索/抓取工具，被 `registry.lua` 调用）
- SQLite，后续如需要可引入

## 目录结构

```text
.
├── Cargo.toml
├── Cargo.lock
├── README.md
├── AGENTS.md
├── HERMES.md            # Hermes gateway 对接说明
├── SSE.md               # 网络模式 SSE 协议说明
├── TEST.md
├── persona.md           # Main Agent 人格（可热加载目标）
├── config.lua           # 基础系统配置
├── registry.lua         # 主 Agent Lua 工具注册表
├── inner.lua            # 潜意识 Lua 工具注册表（shell 类，与 registry.lua 对称）
├── emotion.json         # 实时保存的当前情绪状态（含 time 节律字段）
├── test.lua
├── main.py              # Python 侧入口（实验）
├── pyproject.toml
├── uv.lock
├── tools/
│   └── web_tools.py     # Tavily web 搜索/抓取工具
├── skills/              # 技能定义目录
│   ├── chat/SKILL.md
│   ├── subconscious_day/SKILL.md     # 潜意识 day 观察 skill（加载全文）
│   ├── subconscious_night/SKILL.md   # 潜意识 night 固化 skill（四步工作流，加载全文）
│   └── spider_solitaire/SKILL.md
├── memory/              # 长期记忆落盘目录（night 阶段产物，运行时创建）
└── src/
    ├── lib.rs
    ├── main.rs
    ├── config.rs        # ⚠️ 遗留文件，无任何引用，真正配置在 config/mod.rs
    ├── input.rs
    ├── agent_loop/mod.rs   # 通用 Agent 工具循环内核（LoopContext + run_tool_loop）
    ├── config/mod.rs
    ├── emotion/mod.rs
    ├── event/mod.rs
    ├── harness/mod.rs
    ├── llm/
    │   ├── mod.rs
    │   └── openai.rs
    ├── mcp/mod.rs
    ├── memory/mod.rs
    ├── network/mod.rs
    ├── persona/mod.rs
    ├── proactive/mod.rs
    ├── runtime/mod.rs
    ├── session/mod.rs
    ├── skill/mod.rs
    ├── tool/mod.rs
    └── ui/
        ├── mod.rs
        ├── app.rs
        ├── app_tests.rs
        ├── layout.rs
        ├── message.rs
        └── worker.rs
```

各目录的职责：

- `src/`：Rust 核心代码，包括 TUI、Agent runtime、通用工具循环内核、session、memory、tool registry、LLM adapter、event queue、情绪、潜意识、MCP、网络服务等。
- `llm-toolkit/`：引入的本地 LLM 边界工具库，目前只使用 `essential` feature。
- `tools/`：Python 工具脚本，目前是 `registry.lua` 调用的 web 搜索/抓取实现。
- `skills/`：skills 定义目录。主 Agent 按需挂载索引，潜意识在 day/night 阶段加载对应 skill 全文。
- `memory/`：长期记忆落盘目录，由潜意识 Agent 在 night 阶段写入与整理。运行时按需创建。
- `config.lua`：基础系统配置，包括模型供应商、`base_url`、API key、短期记忆窗口大小、心跳、网络、MCP server 列表等。
- `registry.lua`：主 Agent 的 Lua 工具注册表。
- `inner.lua`：潜意识的 Lua 工具注册表（shell 类），与 `registry.lua` 对称。
- `emotion.json`：实时保存的当前情绪状态，含昼夜节律字段 `time`。
- `persona.md`：Main Agent 的人格提示词，规划中支持热加载。

## 快速开始

### 环境要求

需要安装：

- Rust toolchain，建议使用最新 stable。
- Cargo。
- （可选，运行 web 工具时）`uv`，用于执行 `tools/web_tools.py`。

由于 `mlua` 使用了 `vendored` Lua 5.4，一般不需要系统提前安装 Lua。

### 构建

```bash
cargo build
```

### 运行

`config.lua` 不在仓库中（见 `.gitignore`），需自行创建，填写模型 `api_key`：

```lua
return {
    model = {
        base_url = "https://api.deepseek.com/v1",
        api_key = "你的 key",
        name = "deepseek-chat",
    },
    -- memory / heartbeat / network / mcp 字段见 config 加载逻辑
}
```

然后启动 TUI：

```bash
cargo run
```

或以纯网络服务端模式启动（不启动 TUI，仅暴露 OpenAI 兼容 SSE 端点）：

```bash
cargo run -- --network
```

当前 TUI 的操作方式：

- 启动后处于 Normal 模式。
- 按 `e` 进入编辑模式。
- 在编辑模式下输入文本。
- 按 `Enter` 把当前输入加入消息列表。
- 按 `Esc` 回到 Normal 模式。
- 在 Normal 模式下按 `q` 退出。

模型调用在独立 worker 线程中执行，UI 不会阻塞；潜意识 bedroom loop 在 `heartbeat.enabled = true` 时同时运行，并把状态推送到 TUI 的 bedroom 面板。

### 测试

```bash
cargo test
```

各模块均带有对应单元测试。后续每完成一个独立模块，都应补充测试。

## 核心架构

`rata-agent` 的运行时可以分为几层：

```text
Terminal UI (ratatui)
    ↓
Input Interface
    ↓
Harness
    ↓
Session Manager
    ↓
Agent Runtime (共用 agent_loop 工具循环内核)
    ├── Main Agent           ─┐
    ├── Subconscious Agent   ─┤  都实现 LoopContext，复用 run_tool_loop
    │     ├── day 模式：观察 + 调情绪 + 注入（工具循环）
    │     └── night 模式：长期记忆固化（工具循环）
    ├── Memory
    │     ├── 短期记忆（session 级 + 潜意识级，已实现）
    │     └── 长期记忆（文件型，night 固化，已实现）
    ├── Tool Registry（Lua + MCP + 原生工具）
    ├── MCP Adapter
    ├── Skill Loader
    └── Emotion Store（含 time 节律）
```

下面各层描述现状与设计意图。

### Terminal UI

TUI 负责用户交互：

- 接收用户输入。
- 展示消息历史。
- 展示工具调用状态。
- 展示 Agent 状态、会话状态和情绪状态。
- 展示潜意识 bedroom loop 的输出。
- 展示 Main Agent 的提示词快照（prompt overlay）。

TUI 不直接耦合 Agent 核心逻辑。用户输入与模型调用通过 `mpsc` channel 与 worker 线程解耦，UI 主线程只处理绘制与键盘事件，便于测试中 mock。

### Input Interface

输入层应设计为 trait，而不是直接绑定终端事件。这样可以支持：

- TUI 输入。
- 测试输入。
- 心跳输入。
- 脚本输入。
- 后续可能存在的 IPC 输入。

建议方向：

```rust
trait InputSource {
    async fn next_event(&mut self) -> Result<InputEvent>;
}
```

具体实现可以包括：

- `TuiInputSource`
- `HeartbeatInputSource`
- `TestInputSource`

目前 `input.rs` 还是较薄的骨架，主输入仍由 TUI 直接产生。

### Harness

Harness 是包围 Agent runtime 的信息运输层，负责把各种事件送入系统，并把结果分发给 UI、记忆、工具、事件队列等模块。

它应该处理：

- 用户消息。
- Agent 回复。
- 工具调用请求。
- 工具调用结果。
- 心跳事件。
- 情绪状态变化。
- 潜意识 Agent 注入给主 Agent 的提示。
- 错误和日志。

Harness 的重点是让信息流清晰，而不是让模块之间互相直接调用。目前 `harness/mod.rs` 提供了 `HarnessState` 聚合结构，仍是较薄的骨架，信息流实际由 runtime + 事件队列 + worker 共同承担。

### Session Manager

系统支持多个会话。初始至少有两个会话：

- 用户输入会话。
- 自我心跳会话。

短期记忆以 session 为边界。每个 session 保存最近若干条消息，用于构造上下文。

后续可以加入：

- 会话创建和切换。
- 会话归档。
- 会话摘要。
- 不同会话的独立 persona 或工具权限。

### Agent Runtime

Agent runtime 负责调用模型并处理模型输出。核心职责包括：

- 构造 prompt（系统提示词 + persona + 情绪 + 潜意识注入 + 已挂载技能索引 + session 短期记忆）。
- 调用模型 API。
- 解析模型回复与工具调用。
- 触发工具调用并把结果写回短期记忆与事件队列。
- 对连续失败的工具做熔断。

模型配置来自 `config.lua`，包括：

- `base_url`
- `api_key`
- `model`（对应 Lua 中的 `name` 字段）
- `timeout_seconds`
- `max_tokens`
- 短期记忆窗口大小（`memory.short_term_max_messages`）

## 主 Agent 与潜意识 Agent

系统中存在两个长期 Agent：

- Main Agent：直接面向用户，处理主要对话、工具调用和任务执行。
- Subconscious Agent：读取事件队列，观察系统状态，注入提示，调整情绪；在 night 阶段额外承担长期记忆固化。

### Main Agent

Main Agent 的输入主要来自：

- 用户消息。
- 工具调用结果。
- 潜意识 Agent 注入的提示。
- 当前 persona。
- 当前 session 的短期记忆。
- 长期记忆（由潜意识 night 写入 `memory/`，主 Agent 读取注入尚未实现）。
- 当前情绪状态（含 `time` 节律）。

Main Agent 的输出可以是：

- 普通回复。
- 工具调用请求。
- 子 Agent 调用请求。（尚未实现）
- 记忆写入请求。（尚未实现）
- 事件记录。

**昼夜门控（已实现）**：Main Agent 在 night 期间只接收消息、不处理。具体而言，`time == Night` 时新到达的用户消息仍会入事件队列并写入短期记忆，但 runtime 不调用 LLM，直接返回占位回复 `(sleeping...)`。day 恢复后正常处理。该门控在 `handle_session_message_with_progress` 入口统一实现，TUI 与网络模式共用同一入口，因此一处覆盖两处。

### Subconscious Agent

Subconscious Agent 不直接对用户说话。它的职责是后台认知循环，并按当前 `time` 在两个行为模式间切换：

#### day 模式（已实现）

- 读取跨会话事件队列。
- 根据用户行为、工具结果、心跳和历史状态判断是否需要介入。
- 通过 `inject_prompt` 向 Main Agent 注入 prompt。
- 通过 `set_emotion` 修改情绪状态。
- **全量缓存**：day 期间，潜意识在增量读取 event 的同时，把所有 session 的历史事件完整保存在 `day_events` 缓存里，供 night 阶段整理使用。
- 通过 `set_time("night")` 主动进入 night（见「昼夜切换」）。

它可以感知：用户输入、工具调用结果、心跳、情绪状态、其它系统事件。
它可以修改：情绪状态、注入给 Main Agent 的内部提示。
它不应直接篡改用户会话历史。

#### night 模式（已实现）

- **不再处理新事件**：全局事件队列仍可入队，但 night 期间潜意识不消费新事件，留到下一个 day 再处理。
- **承担长期记忆固化**：把 day 阶段缓存的完整事件，通过同一个工具循环（加载 `subconscious_night` skill），整理成文件型长期记忆落盘。详见「长期记忆与昼夜节律」。
- 整理完成后主动调用 `set_time("day")` 唤醒，回到 day 模式。

当前实现：`proactive/mod.rs` 中的 `run_subconscious_loop` 是 bedroom loop 的主循环，由 `ui/worker.rs::run_bedroom_loop` 在 TUI 模式下启动（`--network` 模式由 `network/mod.rs` 启动）。它与主 Agent 同构：增量拉取事件队列 → `SubconsciousObservation` summary 推入潜意识短期记忆 + `observe` 即时调情绪 → 周期到按 `time` 加载对应 skill 全文 → `agent_loop::run_tool_loop` 跑 OpenAI function calling 工具循环（工具来自 `inner.lua` + `build_subconscious_tools` 原生状态工具）→ 结果写回短期记忆。day/night 跳变由循环检测 `prev_time` 执行副作用（灌素材/清缓存/水位线清队列）。

## 昼夜切换

昼夜状态不是定时器驱动的，而是**由潜意识 Agent 主动发起**的工具调用：

- **`sleep`（入睡，day → night）**：day 阶段的潜意识调用 `set_time("night")`。Rust 侧校验前置条件——**只有 `energy < 5` 时才允许入睡**，否则工具返回"还有精力，暂时不能入睡"的错误回灌给 LLM，保持 day 模式。校验通过则把 `time` 置为 `Night` 并写回 `emotion.json`，循环检测到跳变后进入 night 固化流程。
- **`wake`（醒来，night → day）**：night 阶段的潜意识在完成固化后调用 `set_time("day")`。`time` 置为 `Day` 并写回 `emotion.json`，循环检测到跳变后清 `day_events` 缓存 + 按水位线清队列旧事件。

`sleep`/`wake` 的规则与时机约定写进 skill 文档（`skills/subconscious_day/SKILL.md`、`skills/subconscious_night/SKILL.md`），由潜意识在对应阶段加载遵循。能量阈值与切换语义属于系统硬约束，由 Rust 侧强制（energy 不足则 sleep 失败），不交给模型自由发挥。

## 事件队列

事件队列是跨 session 的系统事实流。所有重要输入和输出都记录为事件。

当前事件类型（`EventKind`）：

- `UserMessage`
- `AssistantMessage`
- `ToolCallRequested`
- `ToolCallFinished`
- `ToolCallFailed`
- `Heartbeat`
- `MainAgentTurn`
- `Error`

事件记录包含：event id、event type、timestamp、session id、source、payload。

当前是内存队列实现，支持按 id 增量拉取（`events_after`）与按水位线截断（`retain_after`），供潜意识循环消费。后续如需要跨进程持久化或重放，可引入 SQLite。

**与昼夜节律的交互（已实现）**：

- night 期间事件队列照常入队（用户消息等仍记录），但潜意识不消费新事件。
- day→night 跳变时记录水位线（= `last_seen_event_id`，潜意识已读到的位置）。
- wake（night→day）时，`retain_after(水位线)` 清理 id ≤ 水位线的旧事件（这些事件已在 night 被整理进长期记忆），night 期间新入队的事件保留，留待下一个 day 处理。这样可以避免队列无限增长，又不丢失 night 期间发生的、尚未被整理的事件。

规划中的 `memory_written` / `config_reloaded` / `persona_reloaded` 等事件尚未加入。

## 情绪系统

情绪状态 `EmotionState` 包含四个数值字段加一个昼夜节律字段 `time`：

| 字段 | 类型 | 含义 |
|---|---|---|
| `energy` | f32 [0,100] | 精力。低于 5 才能入睡。 |
| `boredom` | f32 [0,100] | 无聊度。 |
| `curiosity` | f32 [0,100] | 好奇心。 |
| `mood` | f32 [0,100] | 心情（0 不开心，100 很开心）。 |
| `time` | `Day` / `Night` | 昼夜节律。默认 `Day`，仅潜意识可改。 |

`time` 和情绪四元组一起持久化到 `emotion.json`。旧文件没有 `time` 字段时默认 `Day`（`#[serde(default)]` 向后兼容）。`normalized()` 只 clamp 四个数值，不触碰 `time`。

情绪状态可以被 Main Agent 和 Subconscious Agent 感知，但**只有 Subconscious Agent 能修改它**（包括 `time`）。潜意识通过 `set_emotion`/`set_time` 原生工具修改情绪并实时写回 `emotion.json`，Main Agent 在构造请求时把当前情绪读入系统提示词的 `[Subconscious area]` 段。day/night 切换时，`time` 的变化通过 `emotion.json` 持久化，并影响潜意识与主 Agent 的行为分支。

`emotion.json` 形态：

```json
{
  "energy": 50.0,
  "boredom": 0.0,
  "curiosity": 50.0,
  "mood": 50.0,
  "time": "day"
}
```

## 记忆系统

### 短期记忆（已实现）

短期记忆是 session-based 的。`ShortTermMemory` 是一个带 `max_messages` 上限的消息队列，超出后丢弃最旧条目，只保留最近 N 条。它被 `Session` 持有，数据复用 `llm::{LlmMessage, Role}`。

`AgentRuntime::build_request` 在构造请求时，把系统提示词与当前 session 的短期记忆消息拼接为模型上下文。用户消息、助手回复、工具结果（以 `Role::User` 文本形式）都会写入短期记忆，同时各步都写入事件队列。

配置项放在 `config.lua`：

```lua
memory = {
    short_term_max_messages = 30,
}
```

短期记忆在昼夜节律中**不被清理**：night 固化长期记忆后，各 session 的短期记忆窗口原样保留，下一个 day 继续在此基础上累积。

### 长期记忆（已实现，详见下节）

长期记忆为文件型，不做 RAG。它不是由 Main Agent 在对话中即时写入，而是由 Subconscious Agent 在 night 阶段，把 day 期间积累的完整事件整理、总结后落盘到 `memory/`。完整实现见下一节「长期记忆与昼夜节律」。

## 长期记忆与昼夜节律

这一节描述长期记忆与昼夜节律的实现。它把 day/night、事件缓存、固化工作流、文件组织等线索汇成一条完整链路，核心代码在 `proactive/mod.rs` 与 `agent_loop/mod.rs`。

### 设计目标

- 长期记忆是**潜意识在 night 阶段的剧烈活动产物**，不是主 Agent 对话中的副产物。
- 形态为文件型，不做 RAG、不做向量检索。
- 写入边界清晰：只有 night 阶段的潜意识通过受控的工具循环写入，避免模型随意污染长期记忆。
- 昼夜节律由潜意识自主驱动（`sleep`/`wake`），能量是入睡的硬约束。

### 完整链路

```text
day 阶段
  ├─ 增量读事件 → observe（即时调情绪）→ summary 推入潜意识短期记忆
  ├─ 全量缓存所有 session 历史事件到 day_events
  ├─ 周期到：加载 subconscious_day skill 全文 + 情绪 → run_tool_loop 工具循环
  │         （工具：set_emotion / inject_prompt / set_time）
  └─ energy < 5 时 set_time("night") → time = Night，进入 night
        │
night 阶段
  ├─ 不消费新事件（队列照常入队，记水位线 = last_seen_event_id）
  ├─ day_events 的 summary 灌入潜意识短期记忆作固化素材
  ├─ 加载 subconscious_night skill 全文 → run_tool_loop 记忆固化工具循环
  │     工具集：run_shell_command（+ set_time 唤醒）
  │     四步：扫描现有记忆 → 总结成事件 → 写入合适文件 → 整理使有序
  └─ 固化完成 → set_time("day") → time = Day
        ├─ clear day_events 缓存
        ├─ 按水位线 retain_after 清理队列旧事件
        └─ 下一个 day 重新累积
```

### night 记忆固化循环

night 阶段的潜意识不再是单次 LLM 调用 + 解析 decision，而是长成一个**带工具循环的子 runtime**，结构与主 Agent 的工具循环一致（多轮、对连续失败工具熔断）：

- **系统提示词**：记忆 skill 全文（`skills/subconscious_night/SKILL.md`，night 阶段直接加载全文，不像主 Agent 那样只挂索引）。
- **用户消息**：day 阶段缓存的完整事件序列（`day_events`），整理成 "Day's events to consolidate" 灌入潜意识短期记忆。
- **工具集**：`run_shell_command`（来自 `inner.lua`）+ `set_time`（唤醒）。潜意识通过 shell 完成文件扫描、读写、整理，night 不接入 MCP/web/情绪工具。
- **循环**：复用 `agent_loop::run_tool_loop`。LLM 输出工具调用 → 执行 → 结果回灌潜意识短期记忆 → 继续下一轮，直到 LLM 认为四步完成并调用 `set_time("day")`。
- **终止**：`set_time("day")` 被调用即结束 night，回到 day。唤醒本身是工具循环里的一次工具调用。

`day_events` 在 night 结束（唤醒）后被 clear，下一个 day 从空开始重新累积。

### 四步工作流

记忆 skill（`skills/subconscious_night/SKILL.md`）详细描述以下四步，潜意识在 night 阶段按此推进：

1. **扫描现有记忆**：用 shell 检查 `memory/` 现有的文件组织方式和大致内容，了解已有结构，避免重复或冲突。
2. **总结成事件**：把 day 阶段缓存的事件序列总结、去重、归并成若干条有意义的"事件"或"事实"，而非逐条搬运原始对话。
3. **写入合适文件**：把上一步的事件以合适的方式写进合适的文件——按主题/类型分文件，追加而非覆盖，保持可读的 markdown 结构。
4. **整理使有序**：组织历史记忆，使之更有序——合并冗余、修正结构，保证长期记忆随时间收敛而非发散。

四步是指导顺序而非死板流水线，潜意识可以在循环中迭代。

### 长期记忆文件组织

长期记忆全部以文件形式组织在仓库根的 `memory/` 目录下。约定结构：

```text
memory/
├── facts.md            # 关于用户/世界的稳定事实
├── preferences.md      # 用户偏好与习惯
├── projects/
│   └── rata-agent.md   # 按项目归档的过程与结论
└── sessions/
    └── 2026-06-19.md   # 按日期归档的会话纪要
```

具体分类由记忆 skill 约定，潜意识在 night 阶段据此决定每条事件写进哪个文件。目录结构与文件划分不是 Rust 硬编码的，而是 skill 文档里的约定，便于后续调整而无需改代码。

### 与各模块的边界

- **主 Agent**：night 期间被门控，只接收消息不处理；不直接写长期记忆。
- **潜意识 day**：只缓存事件、调情绪、注入 prompt，不写长期记忆。
- **潜意识 night**：唯一写长期记忆的角色，通过受控工具循环（仅 `run_shell_command`）写入。
- **短期记忆**：不被昼夜节律清理，跨 day 持续。
- **事件队列**：night 不消费新事件；wake 时按水位线清旧事件。

## Lua 配置与热加载

项目希望避免因为配置或系统 prompt 改动而重新编译或重启。因此以下内容应由外部文件提供并支持热加载：

- 基础配置。
- Agent prompt。
- Persona。
- 工具注册表。
- 情绪状态（含 `time` 节律）。

> 现状：加载均已实现；**文件变更热加载尚未实现**。`Persona` 提供了手动 `reload()`，但没有任何文件监听机制；`emotion.json` 是被运行时写回的状态文件而非被监听的配置。

### config.lua

`config.lua` 用于基础系统配置。完整字段示例：

```lua
return {
    model = {
        base_url = "https://api.example.com/v1",
        api_key = "...",
        name = "example-model",
        timeout_seconds = 120,
        max_tokens = 4096,
    },
    memory = {
        short_term_max_messages = 30,
    },
    heartbeat = {
        enabled = true,
        interval_seconds = 60,
    },
    network = {
        host = "127.0.0.1",
        port = 8642,
    },
    mcp = {
        servers = {
            {
                name = "spider",
                command = "../spider-solitaire/target/debug/spider-solitaire",
                args = { "--mcp", "--no-ui", "--mcp-primary" },
            },
        },
    },
}
```

注意：昼夜节律 `time` 不在 `config.lua` 里配置，而是作为情绪状态的一部分存放在 `emotion.json`，由潜意识在运行时切换。`config.lua` 只配置静态系统参数。

### registry.lua

`registry.lua` 是工具注册表。它返回工具列表，每个工具包含：

- `name`
- `description`
- `parameters`（对齐 LLM 工具 schema 的 JSON Schema 结构）
- `execute`

推荐结构：

```lua
return {
    {
        name = "run_shell_command",
        description = "A tool to run local shell commands.",
        parameters = {
            type = "object",
            properties = {
                command = {
                    type = "string",
                    description = "The shell command to execute"
                }
            },
            required = { "command" }
        },
        execute = function(input)
            local cmd = input.command
            local handle = io.popen(cmd)
            local result = handle:read("*a")
            handle:close()
            return result
        end
    }
}
```

Rust 侧提供两个能力：

- `ToolRegistry::definitions()` 收集所有工具的 schema，传给模型。
- `ToolRegistry::execute(&ToolCall)` 根据模型返回的工具名称和参数，执行对应 Lua 函数。

night 阶段的记忆固化循环复用同一个 `ToolRegistry`，但只向 LLM 暴露 `run_shell_command`。工具注册表热加载后，新工具和工具描述应能在下一次模型调用时生效（尚未实现文件监听）。

### emotion.json

`emotion.json` 当前内容（已含 `time` 节律字段）：

```json
{
  "energy": 50.0,
  "boredom": 0.0,
  "curiosity": 50.0,
  "mood": 50.0,
  "time": "day"
}
```

情绪状态可以被 Main Agent 和 Subconscious Agent 感知，但只有 Subconscious Agent 能修改它（包括 `time`）。潜意识通过 `set_emotion`/`set_time` 原生工具修改情绪并实时写回 `emotion.json`，Main Agent 在构造请求时把当前情绪读入系统提示词的 `[Subconscious area]` 段。`time` 的 day/night 切换会持久化到此文件。

## 工具调用

工具调用是项目核心能力之一。目标是让工具定义热加载、工具 schema 明确、工具执行边界清晰。

当前支持的工具类型：

- Lua 工具：由 `registry.lua` 定义。 ✔
- MCP 工具：由 MCP server 提供，Rust 侧负责发现并注册。 ✔
- 子 Agent 工具：把某个任务委托给另一个 Agent 执行。（尚未实现）

工具调用流程：

```text
Model response
    ↓
Tool call parser
    ↓
Tool registry lookup
    ↓
Tool executor
    ↓
Tool result event
    ↓
Agent runtime
```

工具执行结果写入事件队列，并进入对应 session 的短期记忆。当前工具结果以 `Role::User` 文本形式写回，尚未使用 OpenAI 的结构化 `tool` message 协议。night 记忆固化循环复用同一套工具执行机制，但限定工具子集为 `run_shell_command`。

## MCP

MCP 集成目标：

- 从配置读取 MCP server 列表。 ✔
- 启动或连接 MCP server（stdio）。 ✔
- 自动发现工具。 ✔
- 将 MCP 工具注册到统一 Tool Registry，工具名称使用 `mcp_{server}_{tool}` 前缀避免冲突。 ✔
- 工具调用失败时返回结构化错误。 ✔

`config.lua` 的 `mcp.servers` 字段配置 server，启动时由 `McpRegistry::connect_stdio_servers` 连接并挂载到 `ToolRegistry`。`skills/` 下保留的 Hermes 风格 MCP 使用说明可作为参考，但 `rata-agent` 不需要完全复制 Hermes 的配置格式。

## Skills

`skills/` 目录用于存放可按需加载的技能说明和工具约定。

主 Agent 的 skills 不默认全部注入上下文，而只注入技能索引（名称、路径、描述），由模型在需要时用 `run_shell_command` 执行 `cat <路径>/SKILL.md` 自行读取全文。

**例外：潜意识 skill**（`skills/subconscious_day/SKILL.md`、`skills/subconscious_night/SKILL.md`）由潜意识 Agent 在 day/night 阶段**直接加载全文**作为系统提示词，不走索引机制（`SkillRegistry::content_by_name`）。

一个 skill 可以包含：

- 描述文件（`SKILL.md`，支持 frontmatter 中的 `name` / `description`）。
- 使用说明。
- 工具 schema。
- 外部依赖说明。
- 示例。
- 约束和安全提示。

`SkillRegistry::load_from_dir` 递归扫描 `skills/`，解析 `SKILL.md` / `DESCRIPTION.md` 的 frontmatter。`mounted_prompt()` 产出注入 Main Agent 系统提示词的技能索引；`content_by_name` 供潜意识取某个 skill 的正文全文。

## Persona

Persona 是 Main Agent 的系统人格。当前从 `persona.md` 加载，注入系统提示词的 `[Persona]` 段。

建议规划：

```text
persona/
├── main.md
└── subconscious.md
```

- `main.md`：Main Agent 的系统人格和行为约束。
- `subconscious.md`：Subconscious Agent 的后台观察、介入和情绪调整规则。

Persona 修改后可以产生 `persona_reloaded` 事件，便于调试和回放（事件尚未定义）。

## 开发纪律

项目开发应遵守以下原则：

- 输入必须抽象成接口，便于测试中 mock。
- 复杂模型、协议和格式优先寻找成熟库，不要手写几千行重复实现。
- 高频功能应提供易用工具，例如宏、helper 或统一 registry API。
- 每完成一个模块都应补测试。
- Rust 核心逻辑和 TUI 展示逻辑应解耦。
- 配置、prompt、persona 和工具定义应尽量外置并支持热加载。
- 对用户可见的错误要结构化，便于 UI 展示和模型理解。
- 长期记忆的写入边界必须清晰：只有 night 阶段的潜意识通过受控工具循环可写，避免模型随意污染。

## 开发路线

已落地的路线，标注完成度：

1. **整理 TUI 和输入抽象** — TUI 已拆分为 `app` / `ui` / `worker` / `message` / `layout` 等模块；`InputSource` trait 仍是建议方向，`input.rs` 为薄骨架。
2. **引入配置加载** — `config.lua` 加载与校验已实现；文件修改检测和热加载尚未实现。
3. **实现事件队列** — 内存队列与增量拉取（`events_after`）+ 水位线截断（`retain_after`）已实现。
4. **实现 session 和短期记忆** — `SessionId` / `Session` / `SessionManager` 与短期记忆已实现，预置 user-input 与 self-heartbeat 两个 session。
5. **实现 Lua 工具注册表** — `registry.lua` 读取、校验、schema 收集、按名执行已实现；registry 热加载尚未实现。
6. **接入模型调用** — `LlmClient` trait、`OAiClient` 适配器、工具 schema 注入、普通回复与工具调用解析已实现。
7. **接入 MCP** — stdio 连接、工具发现、统一注册、命名前缀、错误处理已实现。
8. **实现潜意识 Agent 和情绪系统** — bedroom loop、事件观察、情绪调整、prompt 注入、`emotion.json` 写回已实现。
9. **`EmotionState` 增加 `time` 节律字段** — `Day`/`Night` 枚举，持久化到 `emotion.json`，默认 `Day`，向后兼容。
10. **抽象通用 Agent 工具循环内核** — `agent_loop` 模块：`LoopContext` trait + `run_tool_loop`，主 Agent runtime 复用，零回归。
11. **原生工具支持 + 潜意识状态工具** — `ToolRegistry` 支持 `NativeTool`（优先级 原生 > MCP > Lua）；`build_subconscious_tools` 实现 `inject_prompt`/`set_emotion`/`set_time`（sleep 需 energy<5）；`inner.lua` 潜意识工具注册表。
12. **潜意识重写为工具循环范式** — `run_subconscious_loop` 改为与主 Agent 同构的 OpenAI function calling 工具循环；潜意识短期记忆；day/night 同一循环加载不同 skill。
13. **night 门控 + day_events 缓存 + wake 清理 + 主 Agent 门控** — day 全量缓存；night 不消费新事件；day→night 灌素材+记水位线；wake 清缓存+`retain_after` 清队列；主 Agent runtime 入口 night 门控。
14. **skill 文档** — `skills/subconscious_day/SKILL.md`（day 观察）+ `skills/subconscious_night/SKILL.md`（night 四步固化）；`SubconsciousPrompts` 从 skill 文件加载，fallback 到内嵌。

尚未实现的后置项：

- 文件变更热加载（config / persona / registry / emotion）。
- OpenAI 结构化 tool message 协议。
- 子 Agent 工具。
- heartbeat session 内的独立心跳对话轮次。
