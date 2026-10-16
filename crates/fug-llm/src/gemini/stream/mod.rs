//! `wire::GenerateContentResponse` (SSE chunk) → `fug_kernel::LlmStreamEvent`
//! 변환 (state machine).
//!
//! ground-truth § 6 errors-as-data — chunk 안 functionCall args 직렬화
//! 실패 등 *변환 단계* 의 비정상도 `LlmError::Transport` 데이터화.
//!
//! # anthropic 패턴 차이
//!
//! anthropic SSE 는 *event 단위 delta-style* — 각 SSE event 가 한 종류의
//! delta (`content_block_delta` 안 `text_delta` 등) 1개를 운반. fug 의
//! `LlmStreamEvent` 도 1:1 매핑.
//!
//! Gemini SSE 는 *chunk 단위 cumulative-style* — 각 chunk 가 완전한
//! `GenerateContentResponse` 모양. 한 chunk 가 *여러 parts* (text + 또
//! functionCall + 또 마지막엔 usageMetadata + finishReason) 동시 운반
//! 가능. 그래서 `translate` 가 `Vec<LlmStreamEvent>` 반환 (한 chunk →
//! 0..N events).
//!
//! # 합성 시점
//!
//! Gemini 는 별도 stream-start event 부재 → 첫 chunk 진입 시 `MessageStart`
//! 합성. id 는 chunk 의 `responseId` (Gemini 2.5+) 또는 부재 시 `""`.
//!
//! Gemini `finishReason: "STOP"` 은 일반 종료 + functionCall 회신 양쪽 모두
//! 사용 → `state.saw_function_call` flag 로 `LlmStopReason::EndTurn` 과
//! `ToolUse` 분기.
//!
//! # Done 멱등성
//!
//! `state.done_emitted` flag 로 Done 1회만 emit (방어적 — 마지막 chunk 외
//! 위치에 finishReason 가 도착하는 변종 응답 대비).
//!
//! # 모듈 분리 (FUG-117)
//!
//! 책임별 sub-module 진입:
//! - `state` — `take_message_start_if_first` + `extract_candidate_zero`.
//! - `parts` — `translate_part` + `to_tool_call_chunk`.
//! - `done` — `take_done_if_terminal` + `map_finish_reason` + `usage_to_fug`.
//!
//! 모듈 path 는 `crate::gemini::stream::*` 유지 — sub-module 함수는
//! `mod.rs` 의 내부 `use` 로 가져와서 `translate` 가 그대로 호출.

use fug_kernel::{LlmError, LlmStreamEvent};

use super::wire::GenerateContentResponse;

mod done;
mod parts;
mod state;

#[cfg(test)]
mod tests;

use done::take_done_if_terminal;
use parts::translate_part;
use state::{extract_candidate_zero, take_message_start_if_first};

/// `translate` 호출 사이에 보존되는 누적 상태.
///
/// 4 field —
/// (1) `sent_message_start` — MessageStart 합성을 1회만.
/// (2) `saw_function_call` — STOP finishReason 의 ToolUse/EndTurn 분기.
/// (3) `done_emitted` — Done 1회만 emit.
/// (4) `synthesized_call_counter` (FUG-88) — Gemini contract 가 functionCall
///     에 id 를 보내지 않을 때 adapter 가 `fug_call_N` 형식 합성 id 발화.
///     counter 는 한 stream (한 turn 의 한 LLM 호출) 안에서 monotonic — 같은
///     turn 안 multi-tool call 의 합성 id distinct 보장. fug-kernel 의
///     `accumulate_tool_call` 이 *같은 id 는 같은 block 으로 압축* 하는 path
///     와 정합 (distinct id → 별 ToolCallBlock 분리 → tool_result 매칭 1:1).
///
/// FUG-110 — text/functionCall part 의 thoughtSignature 는 `LlmStreamEvent::
/// ReasoningContextChunk { provider_tag: Gemini, opaque_payload }` 로 *외부
/// 표면 emit*. 이전 FUG-99 의 adapter-internal `text_thought_signatures` Vec
/// 및 FUG-98 의 ToolCallId `\u{1F}` 인코딩은 모두 폐기 (transcript = source
/// of truth, client store 제거).
#[derive(Debug, Default)]
pub(super) struct StreamState {
    pub(super) sent_message_start: bool,
    pub(super) saw_function_call: bool,
    pub(super) done_emitted: bool,
    pub(super) synthesized_call_counter: u32,
}

/// 한 SSE chunk 를 0..N 개의 `LlmStreamEvent` 로 변환.
///
/// 3 단계 outline:
/// 1. `take_message_start_if_first` — 첫 chunk 에 한해 MessageStart 합성.
/// 2. `extract_candidate_zero` — candidates[0] 의 parts + finish_reason 추출.
///    각 part 를 `translate_part` 로 변환, Err 발생 시 즉시 stream 종료.
/// 3. `take_done_if_terminal` — finishReason / usageMetadata 도착 시 +
///    `done_emitted` 멱등성 guard → Done emit.
///
/// 반환:
/// - 빈 Vec — yield 없음 (예: 빈 candidates 의 중간 chunk, 또는 Done
///   이미 emit 된 후 추가 chunk).
/// - `Ok(event)` 요소 — yield 할 LlmStreamEvent.
/// - `Err(LlmError)` 요소 — yield 후 stream 종료 (요소가 같은 chunk 안
///   정상 event 뒤에 위치).
pub(super) fn translate(
    state: &mut StreamState,
    chunk: GenerateContentResponse,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    let mut out: Vec<Result<LlmStreamEvent, LlmError>> = Vec::new();

    if let Some(start) = take_message_start_if_first(state, chunk.response_id.as_deref()) {
        out.push(Ok(start));
    }
    let (parts, finish_reason) = extract_candidate_zero(chunk.candidates);

    for part in parts {
        let is_err = translate_part(state, part, &mut out);
        if is_err {
            return out;
        }
    }

    if let Some(done) =
        take_done_if_terminal(state, finish_reason.as_deref(), chunk.usage_metadata)
    {
        out.push(Ok(done));
    }
    out
}
