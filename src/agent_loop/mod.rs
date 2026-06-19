//! 通用 Agent 工具循环内核。
//!
//! 把"构造请求 → 调 LLM → 解析工具调用 → 执行工具 → 结果回灌 → 连续失败熔断 → 轮数上限"
//! 这套循环从 main agent 的 runtime 里抽出来，让 main agent 与潜意识 agent 共用。
//!
//! 循环内核不直接依赖 session / 事件队列 / 具体的进度类型，而是通过 [`LoopContext`]
//! 的几个回调与宿主交互：
//! - `build_request`：宿主负责拼消息历史（system prompt + 短期记忆 + 工具 schema）。
//! - `execute_tool`：宿主负责执行工具（main 用 ToolRegistry，潜意识用原生工具 + inner.lua）。
//! - `on_tool_result`：宿主负责把工具结果回灌进自己的消息历史（main 写 session + event，
//!   潜意识写它自己的短期记忆）。
//!
//! 进度通过 `FnMut(AgentLoopEvent)` 中立回调上报，各宿主各自映射成自己的进度类型
//! （如 main 的 `RuntimeProgress`）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};

use crate::llm::{LlmClient, LlmRequest, LlmResponse, LlmToolCall};
use crate::tool::{ToolCall, ToolOutput};

/// 单轮循环的最大轮数，防止工具循环无限进行。
pub const MAX_TOOL_ROUNDS: usize = 100;
/// 同一个工具连续失败达到该次数即熔断，判定工具不可用。
pub const MAX_CONSECUTIVE_FAILURES: u32 = 5;

/// 循环内核上报给宿主的中立进度事件。
///
/// 宿主把它映射成自己的进度类型（main 的 `RuntimeProgress` 等）。
#[derive(Debug, Clone, PartialEq)]
pub enum AgentLoopEvent {
    /// 一轮请求开始构造前，附上最终发送给 LLM 的请求快照（用于 UI 展示）。
    PromptBuilt { prompt: String },
    /// 进入第 `round` 轮思考（1-based）。
    Thinking { round: usize },
    /// 即将执行一次工具调用。
    ToolCalling { name: String, arguments: serde_json::Value },
    /// 工具调用成功，附输出预览。
    ToolFinished { name: String, output_preview: String },
    /// 工具调用失败，附错误信息。
    ToolFailed { name: String, error: String },
}

/// 循环内核与宿主之间的交互接口。
///
/// 宿主实现这套回调，循环内核只负责"循环 + 熔断 + 上限"，不碰 session / 事件队列。
pub trait LoopContext {
    /// 构造第 `round` 轮要发给 LLM 的请求。
    ///
    /// `round` 从 0 开始。宿主在此把 system prompt、消息历史、工具 schema 拼好。
    fn build_request(&self, round: usize) -> Result<LlmRequest>;

    /// 执行一次工具调用。宿主决定用 ToolRegistry 还是原生工具分发。
    fn execute_tool(&self, call: &ToolCall) -> Result<ToolOutput>;

    /// 工具执行成功后，把结果回灌进宿主自己的消息历史。
    ///
    /// main agent 在此把结果写回 session 短期记忆 + 事件队列；
    /// 潜意识 agent 在此写回它自己的短期记忆。
    fn on_tool_result(&mut self, call: &LlmToolCall, output: &ToolOutput);

    /// 工具执行失败后，把失败信息回灌进宿主的消息历史（让下一轮 LLM 知道工具失败了）。
    fn on_tool_failure(&mut self, call: &LlmToolCall, error: &str);
}

/// 运行一轮工具循环。
///
/// 不断调用 `ctx.build_request` → `llm.complete`，直到：
/// - LLM 不再请求工具调用（返回最终文本），返回该文本；或
/// - 被取消（`cancel_flag` 置位），返回 `"(cancelled)"`；或
/// - 超过 `MAX_TOOL_ROUNDS` 轮，报错；或
/// - 某工具连续失败 `MAX_CONSECUTIVE_FAILURES` 次，报错。
///
/// `emit` 接收中立进度事件；`format_request` 让宿主把 `LlmRequest` 渲染成可展示快照。
pub async fn run_tool_loop<L, E, F>(
    llm: &L,
    mut ctx: impl LoopContext,
    cancel_flag: &AtomicBool,
    mut emit: E,
    format_request: F,
) -> Result<String>
where
    L: LlmClient + ?Sized,
    E: FnMut(AgentLoopEvent),
    F: Fn(&LlmRequest) -> String,
{
    let mut consecutive_failures: HashMap<String, u32> = HashMap::new();

    for round in 0..MAX_TOOL_ROUNDS {
        if cancel_flag.load(Ordering::SeqCst) {
            return Ok("(cancelled)".to_string());
        }
        let request = ctx.build_request(round)?;
        emit(AgentLoopEvent::PromptBuilt {
            prompt: format_request(&request),
        });
        emit(AgentLoopEvent::Thinking { round: round + 1 });
        let response = llm.complete(request).await?;

        if response.tool_calls.is_empty() {
            let content = if response.content.trim().is_empty() {
                "(empty model response)".to_string()
            } else {
                response.content
            };
            return Ok(content);
        }

        for call in response.tool_calls {
            let tool_name = if call.name.is_empty() {
                "(empty)".to_string()
            } else {
                call.name.clone()
            };
            emit(AgentLoopEvent::ToolCalling {
                name: tool_name.clone(),
                arguments: call.arguments.clone(),
            });

            let tool_call = ToolCall {
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            };
            match ctx.execute_tool(&tool_call) {
                Ok(output) => {
                    consecutive_failures.remove(&tool_name);
                    let preview = output.content.clone();
                    emit(AgentLoopEvent::ToolFinished {
                        name: tool_name,
                        output_preview: preview,
                    });
                    ctx.on_tool_result(&call, &output);
                }
                Err(error) => {
                    let count = consecutive_failures
                        .entry(tool_name.clone())
                        .and_modify(|c| *c += 1)
                        .or_insert(1);
                    let message = error.to_string();
                    emit(AgentLoopEvent::ToolFailed {
                        name: tool_name.clone(),
                        error: message.clone(),
                    });
                    ctx.on_tool_failure(&call, &message);
                    if *count >= MAX_CONSECUTIVE_FAILURES {
                        bail!(
                            "tool `{tool_name}` failed {MAX_CONSECUTIVE_FAILURES} times consecutively — tool is unavailable"
                        );
                    }
                }
            }
        }
    }

    bail!("tool loop exceeded {MAX_TOOL_ROUNDS} rounds")
}

/// LLM 不再请求工具调用时，从响应里取出最终回复文本。
///
/// 单独抽出来供宿主在结束循环后复用（如写事件、推 UI）。
pub fn final_answer(response: &LlmResponse) -> String {
    if response.content.trim().is_empty() {
        "(empty model response)".to_string()
    } else {
        response.content.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LlmResponse, MockLlmClient};
    use crate::tool::ToolDefinition;

    /// 一个最小 LoopContext：记录所有 tool 调用与回灌，把工具结果拼进下一轮的 messages。
    struct EchoContext {
        messages: Vec<crate::llm::LlmMessage>,
        tool_results: Vec<String>,
    }

    impl LoopContext for EchoContext {
        fn build_request(&self, _round: usize) -> Result<LlmRequest> {
            Ok(LlmRequest {
                messages: self.messages.clone(),
                tools: Vec::new(),
            })
        }

        fn execute_tool(&self, call: &ToolCall) -> Result<ToolOutput> {
            // 简单回显工具名 + 参数
            Ok(ToolOutput {
                name: call.name.clone(),
                content: format!("ran {}: {}", call.name, call.arguments),
            })
        }

        fn on_tool_result(&mut self, _call: &LlmToolCall, output: &ToolOutput) {
            self.tool_results.push(output.content.clone());
        }

        fn on_tool_failure(&mut self, _call: &LlmToolCall, _error: &str) {}
    }

    #[tokio::test]
    async fn returns_final_text_when_no_tool_calls() {
        let llm = MockLlmClient::new("hello");
        let ctx = EchoContext {
            messages: vec![],
            tool_results: vec![],
        };
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let answer =
            run_tool_loop(&llm, ctx, &cancel, |e| events.push(e), |_| "snapshot".to_string())
                .await
                .unwrap();
        assert_eq!(answer, "hello");
        // 至少有 PromptBuilt + Thinking 两个事件
        assert!(events.iter().any(|e| matches!(e, AgentLoopEvent::Thinking { round: 1 })));
    }

    #[tokio::test]
    async fn runs_tool_then_finishes() {
        let llm = MockLlmClient::from_responses([
            LlmResponse {
                content: String::new(),
                tool_calls: vec![LlmToolCall {
                    id: "1".to_string(),
                    name: "echo".to_string(),
                    arguments: serde_json::json!({ "text": "hi" }),
                }],
                raw_body: None,
            },
            LlmResponse::text("done"),
        ]);
        let ctx = EchoContext {
            messages: vec![],
            tool_results: vec![],
        };
        let cancel = AtomicBool::new(false);
        let answer =
            run_tool_loop(&llm, ctx, &cancel, |_| {}, |_| "s".to_string()).await.unwrap();
        assert_eq!(answer, "done");
    }

    #[test]
    fn final_answer_handles_empty() {
        assert_eq!(final_answer(&LlmResponse::text("")), "(empty model response)");
        assert_eq!(final_answer(&LlmResponse::text("   ")), "(empty model response)");
        assert_eq!(final_answer(&LlmResponse::text("ok")), "ok");
    }

    // 防止未使用导入告警：ToolDefinition 在未来扩展时会用，这里保留引用。
    #[test]
    fn tool_definition_traits_compile() {
        let _ = ToolDefinition {
            name: "x".to_string(),
            description: "d".to_string(),
            parameters: serde_json::json!({}),
        };
    }
}
