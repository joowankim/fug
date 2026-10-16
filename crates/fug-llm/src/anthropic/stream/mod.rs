//! `wire::MessageEvent` → `fug_kernel::LlmStreamEvent` 변환 (state
//! machine).
//!
//! ground-truth § 6 errors-as-data — Anthropic stream protocol 위반
//! (예: `input_json_delta` 가 active `tool_use` block 외 도착) 도
//! `LlmError::Transport` 데이터화.
//!
//! # state 가 필요한 이유
//!
//! Anthropic SSE 의 `content_block_delta` 는 자기가 *어느 block 의 delta
//! 인지* index 만 보고하고 *kind (text/thinking/tool_use)* 는 안 보고함.
//! 따라서 직전 `content_block_start` 가 set 한 kind + `tool_use.id` 를
//! state 에 보관해야 `input_json_delta` 시점에 `ToolCallId` 결정 가능.
//!
//! 또 `message_delta.usage` 는 *output_tokens 만* incremental — input
//! _tokens 는 `message_start.usage.input_tokens` 가 source. `Done` event
//! yield 시 합쳐 emit.
//!
//! # yield 정책
//!
//! - `content_block_start` (text/thinking) — *yield 없음*, 다음 delta 가
//!   첫 yield.
//! - `content_block_start` (tool_use) — `ToolCallChunk { name_delta:
//!   Some(name), args_delta: None }` 즉시 yield (name 시드).
//! - `content_block_stop` / `message_stop` / `ping` — yield 없음 (state
//!   reset 또는 silent skip).
//! - `message_delta` 에서 `Done` 즉시 yield — `message_stop` 은 skip
//!   (Anthropic spec 상 message_stop 이 따라오지만 fug 의 Done 은 한
//!   번만, message_delta 가 stop_reason source).

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{LlmStopReason, MessageId, ToolCallId, Usage};

use super::wire::{
    AssistantContentBlock, ContentBlockDelta, MessageEvent,
};

/// `translate` 호출 사이에 보존되는 누적 상태.
///
/// 본 state 가 보존하는 것은 *오직 두 가지* — (1) active tool_use block 의
/// id (다음 `input_json_delta` 가 `ToolCallChunk.id` 로 사용), (2) message
/// _start 시점의 input_tokens (`message_delta` 의 output_tokens 와 합쳐
/// `Done` yield). text/thinking block 의 *진행 중* 사실 자체는 state 에
/// 보관 안 함 — text_delta / thinking_delta / signature_delta 의 변환이
/// state 무관.
#[derive(Debug, Default)]
pub(super) struct StreamState {
    /// active `tool_use` content_block 의 id — `ContentBlockStart` (ToolUse)
    /// 가 set, 다음 `ContentBlockStart` 또는 `ContentBlockStop` 이 clear.
    /// `Some` 일 때만 `input_json_delta` 가 유효.
    active_tool_use_id: Option<String>,
    /// `message_start.usage.input_tokens` — 1회 시드. `MessageDelta` 의
    /// output_tokens 와 합쳐 `Done` yield 의 usage.input_tokens.
    seed_input_tokens: u32,
}

/// 단일 SSE event 를 `LlmStreamEvent` 로 변환.
///
/// 반환값:
/// - `None` — skip (예: `ping`, `content_block_stop`, text/thinking
///   block 의 start 등 *yield 대상 아닌* event).
/// - `Some(Ok(event))` — yield 할 LlmStreamEvent.
/// - `Some(Err(LlmError))` — yield 후 stream 종료.
pub(super) fn translate(
    state: &mut StreamState,
    event: MessageEvent,
) -> Option<Result<LlmStreamEvent, LlmError>> {
    match event {
        MessageEvent::MessageStart { message } => {
            state.seed_input_tokens = message.usage.input_tokens;
            Some(Ok(LlmStreamEvent::MessageStart {
                id: MessageId(message.id),
            }))
        }
        MessageEvent::ContentBlockStart { content_block, .. } => match content_block {
            AssistantContentBlock::Text { .. } | AssistantContentBlock::Thinking { .. } => {
                // 새 text/thinking block 진입 — 직전 ToolUse 가 active 였다면
                // clear (block 경계는 ContentBlockStop 으로도 표시되지만 방어
                // 적으로 새 block start 시점에도 reset).
                state.active_tool_use_id = None;
                None
            }
            AssistantContentBlock::ToolUse { id, name, .. } => {
                state.active_tool_use_id = Some(id.clone());
                Some(Ok(LlmStreamEvent::ToolCallChunk {
                    id: ToolCallId(id),
                    name_delta: Some(name),
                    args_delta: None,
                }))
            }
        },
        MessageEvent::ContentBlockDelta { delta, .. } => match delta {
            ContentBlockDelta::TextDelta { text } => {
                Some(Ok(LlmStreamEvent::Chunk { delta: text }))
            }
            ContentBlockDelta::InputJsonDelta { partial_json } => {
                match &state.active_tool_use_id {
                    Some(id) => Some(Ok(LlmStreamEvent::ToolCallChunk {
                        id: ToolCallId(id.clone()),
                        name_delta: None,
                        args_delta: Some(partial_json),
                    })),
                    None => Some(Err(LlmError::Transport {
                        msg: "anthropic stream: input_json_delta without active tool_use content_block".into(),
                    })),
                }
            }
            ContentBlockDelta::ThinkingDelta { thinking } => {
                Some(Ok(LlmStreamEvent::ReasoningTraceChunk {
                    delta: thinking,
                    signature_delta: None,
                }))
            }
            ContentBlockDelta::SignatureDelta { signature } => {
                Some(Ok(LlmStreamEvent::ReasoningTraceChunk {
                    delta: String::new(),
                    signature_delta: Some(signature),
                }))
            }
        },
        MessageEvent::ContentBlockStop { .. } => {
            state.active_tool_use_id = None;
            None
        }
        MessageEvent::MessageDelta { delta, usage } => {
            let stop_reason = delta
                .stop_reason
                .as_deref()
                .and_then(map_stop_reason)
                .unwrap_or(LlmStopReason::EndTurn);
            Some(Ok(LlmStreamEvent::Done {
                stop_reason,
                usage: Some(Usage {
                    input_tokens: state.seed_input_tokens,
                    output_tokens: usage.output_tokens,
                }),
            }))
        }
        MessageEvent::MessageStop => None,
        MessageEvent::Ping => None,
        MessageEvent::Error { error } => Some(Err(LlmError::Transport {
            msg: format!(
                "anthropic stream error: {}: {}",
                error.error_type, error.message
            ),
        })),
    }
}

/// Anthropic `stop_reason` 문자열 → `LlmStopReason`. unknown 은 `None`
/// — 호출 측 보수적 default (`EndTurn`).
fn map_stop_reason(s: &str) -> Option<LlmStopReason> {
    match s {
        "end_turn" => Some(LlmStopReason::EndTurn),
        "max_tokens" => Some(LlmStopReason::MaxTokens),
        "tool_use" => Some(LlmStopReason::ToolUse),
        "stop_sequence" => Some(LlmStopReason::StopSequence),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
