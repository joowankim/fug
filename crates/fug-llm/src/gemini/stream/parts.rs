//! Part 변환 — 각 `Part` 를 0..2 `LlmStreamEvent` 로 push.
//!
//! `translate_part` 는 `out` 에 직접 추가 (push 모드) — 반환은 *err 발생
//! 여부* 만. functionCall args 직렬화 실패가 유일한 변환 단계 err 경로.

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{ProviderId, ToolCallId};

use super::super::wire::{FunctionCall, Part};
use super::StreamState;

/// 한 Part → 0..2 `LlmStreamEvent` (push 모드 — `out` 에 직접 추가).
///
/// 반환값 = *err 발생 여부* (true 면 호출처가 stream 종료).
///
/// - `Text` → `Chunk { delta }` (+ thoughtSignature Some 이면
///   `ReasoningContextChunk { Gemini, sig }` 추가 발화).
/// - `FunctionCall` → `ToolCallChunk` (+ thoughtSignature Some 이면
///   `ReasoningContextChunk { Gemini, sig }` 추가 발화). args 직렬화 실패 시 Err.
/// - `FunctionResponse` → silent skip (response stream 에 도착하면 안 됨).
///
/// FUG-110 — sig 가 *별도 ReasoningContextChunk* 로 외부 표면화 (γ 격리 폐기).
/// fug-kernel `stream_assistant.on_reasoning_context_chunk` 가 `ContentBlock::
/// ReasoningContext` 로 별도 block push → transcript 에 자연 보존.
pub(super) fn translate_part(
    state: &mut StreamState,
    part: Part,
    out: &mut Vec<Result<LlmStreamEvent, LlmError>>,
) -> bool {
    match part {
        Part::Text {
            text,
            thought_signature,
        } => {
            out.push(Ok(LlmStreamEvent::Chunk { delta: text }));
            if let Some(sig) = thought_signature {
                out.push(Ok(LlmStreamEvent::ReasoningContextChunk {
                    provider_tag: ProviderId::Gemini,
                    opaque_payload: sig,
                }));
            }
            false
        }
        Part::FunctionCall {
            function_call,
            thought_signature,
        } => {
            state.saw_function_call = true;
            let result = to_tool_call_chunk(state, function_call);
            let is_err = result.is_err();
            out.push(result);
            if !is_err && let Some(sig) = thought_signature {
                out.push(Ok(LlmStreamEvent::ReasoningContextChunk {
                    provider_tag: ProviderId::Gemini,
                    opaque_payload: sig,
                }));
            }
            is_err
        }
        Part::FunctionResponse { .. } => false,
    }
}

/// FUG-88 — Gemini contract 가 functionCall.id 를 보내지 않음 (raw chunk 안
/// *id 필드 자체 부재* 가 2026-06-02 진단으로 확정). id 가 부재 또는 빈
/// string 일 때 adapter 가 `fug_call_N` 형식 합성 id 발화 + state 의 counter
/// 증가. provider 가 의미 있는 id 를 보내면 그 값 그대로.
///
/// FUG-110 — thoughtSignature 는 *별도 ReasoningContextChunk* 로 분리 발화
/// (`translate_part` 에서). 본 함수는 raw id 만 보유 — 옛 `\u{1F}` 인코딩 폐기.
fn to_tool_call_chunk(
    state: &mut StreamState,
    function_call: FunctionCall,
) -> Result<LlmStreamEvent, LlmError> {
    let args_str = serde_json::to_string(&function_call.args).map_err(|e| LlmError::Transport {
        msg: format!(
            "gemini stream: failed to serialize functionCall args for '{}': {e}",
            function_call.name
        ),
    })?;
    let raw_id = match function_call.id {
        Some(id) if !id.is_empty() => id,
        _ => {
            let synthesized = format!("fug_call_{}", state.synthesized_call_counter);
            state.synthesized_call_counter += 1;
            synthesized
        }
    };
    Ok(LlmStreamEvent::ToolCallChunk {
        id: ToolCallId(raw_id),
        name_delta: Some(function_call.name),
        args_delta: Some(args_str),
    })
}
