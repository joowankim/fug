//! Done 합성 — finishReason 도착 시 `Done` 1회만 emit + 매핑.
//!
//! `take_done_if_terminal` 이 `state.done_emitted` 멱등성 guard 와 함께
//! Done 합성. `map_finish_reason` + `usage_to_fug` 가 매핑 helper.

use fug_kernel::LlmStreamEvent;
use fug_types::{LlmStopReason, Usage};

use super::super::wire::UsageMetadata;
use super::StreamState;

/// finishReason 또는 usageMetadata 도착 + `done_emitted` 멱등성 guard 통과 시
/// `Done` 1회 생성. 이후 호출은 `None`.
pub(super) fn take_done_if_terminal(
    state: &mut StreamState,
    finish_reason: Option<&str>,
    usage_metadata: Option<UsageMetadata>,
) -> Option<LlmStreamEvent> {
    if state.done_emitted {
        return None;
    }
    // FUG-82 D8 — finishReason 도착에만 Done emit. 기존은 usageMetadata 단독
    // 도착으로도 Done 을 emit 해서 Gemini 의 cumulative usageMetadata 패턴에서
    // 첫 chunk 의 usage 도착 시점에 stream 을 조기 종료시켰다. 현 조건은 명시
    // 종료 신호 (finishReason) 가 도착할 때만 emit 하고, 그렇지 않으면 후속
    // chunk 또는 stream 의 자연 종료를 기다린다.
    let reason = finish_reason?;
    state.done_emitted = true;
    Some(LlmStreamEvent::Done {
        stop_reason: map_finish_reason(Some(reason), state.saw_function_call),
        usage: usage_metadata.map(usage_to_fug),
    })
}

/// Gemini `finishReason` → `LlmStopReason` 매핑.
///
/// - `STOP` 또는 부재 — saw_function_call 분기 (ToolUse / EndTurn).
/// - `MAX_TOKENS` → MaxTokens.
/// - 그 외 (`SAFETY` / `RECITATION` / `LANGUAGE` / `OTHER` / `BLOCKLIST`
///   / `MALFORMED_FUNCTION_CALL` / unknown) → `EndTurn` 보수적 fallback.
///   - 보수적 fallback 의 의도 — fug 의 LlmStopReason 이 *호출 흐름 분기*
///     용도 (ToolUse 면 tool 실행으로, EndTurn 면 사용자에게 돌려줌).
///     안전 차단 시에는 어차피 응답에 텍스트 부재라 EndTurn 으로 처리해도
///     UI 가 "응답 없음" 으로 보임 → 적절.
fn map_finish_reason(s: Option<&str>, saw_function_call: bool) -> LlmStopReason {
    match s {
        Some("STOP") | None => {
            if saw_function_call {
                LlmStopReason::ToolUse
            } else {
                LlmStopReason::EndTurn
            }
        }
        Some("MAX_TOKENS") => LlmStopReason::MaxTokens,
        _ => LlmStopReason::EndTurn,
    }
}

fn usage_to_fug(u: UsageMetadata) -> Usage {
    Usage {
        input_tokens: u.prompt_token_count,
        output_tokens: u.candidates_token_count,
    }
}
