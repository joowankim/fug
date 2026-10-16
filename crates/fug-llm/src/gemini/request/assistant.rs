//! Assistant / User / ToolResult 메시지 → wire `Content` 변환.
//!
//! 핵심 entry — [`walk_messages`] — state machine 으로 메시지 sequence 를 순회 +
//! `system_parts` 누적 + `Content` 시퀀스 산출. 세부:
//! - [`flush_pending`] — 연속 ToolResult 그룹화 buffer flush.
//! - [`user_text_content`] / [`model_parts_content`] — role wrapping.
//! - [`to_assistant_parts`] — `LlmContent` vec → `Part` vec (Text/ToolCall/
//!   ReasoningContext peek-ahead 매핑).
//! - [`take_next_reasoning_context`] — Text/ToolCall 직후 ReasoningContext
//!   consume + `thought_signature` 추출.
//! - [`to_function_response_part`] — `LlmMessage::ToolResult` → wire
//!   `Part::FunctionResponse` (name 복원 + payload wrap).

use std::collections::HashMap;
use std::iter::Peekable;

use fug_types::{LlmContent, LlmMessage, ProviderId, ToolCallId, ToolResult};

use crate::gemini::wire::{Content, FunctionCall, FunctionResponse, Part};
use crate::reasoning::filter_reasoning_context_for;

use super::RequestBuildError;

/// 메시지 sequence 를 state machine 으로 순회 — system parts 와 wire
/// contents 동시 산출.
///
/// 상태:
/// - `system_parts` — `system_prompt` + 모든 leading `System` 메시지 누적.
/// - `seen_non_system` — System 위치 invariant guard.
/// - `pending_function_responses` — 연속 `ToolResult` 의 그룹화 buffer.
///   다음 User/Assistant 진입 시 1 user Content 로 flush.
/// - `call_id_to_name` — `LlmMessage::ToolResult` 의 missing name 복원용 매핑.
///   직전 Assistant `FunctionCall(id, name)` 로 매핑 복원.
pub(super) fn walk_messages(
    messages: Vec<LlmMessage>,
    initial_system_prompt: Option<String>,
) -> Result<(Vec<String>, Vec<Content>), RequestBuildError> {
    let mut system_parts: Vec<String> = initial_system_prompt.into_iter().collect();
    let mut contents: Vec<Content> = Vec::new();
    let mut pending_function_responses: Vec<Part> = Vec::new();
    let mut call_id_to_name: HashMap<ToolCallId, String> = HashMap::new();
    let mut seen_non_system = false;

    for msg in messages.into_iter() {
        match msg {
            LlmMessage::System { content } => {
                if seen_non_system {
                    return Err(RequestBuildError::SystemMessageNotAtStart);
                }
                system_parts.push(content);
            }
            LlmMessage::ToolResult(tr) => {
                seen_non_system = true;
                pending_function_responses.push(to_function_response_part(tr, &call_id_to_name));
            }
            LlmMessage::User { content } => {
                seen_non_system = true;
                flush_pending(&mut contents, &mut pending_function_responses);
                contents.push(user_text_content(content));
            }
            // FUG-105 — UserMultimodal 은 *provider-tagged opaque blob* entry
            // path. M1 자리 OpenAI Responses 만 자기 tag 디코드 → wire 동봉.
            // Gemini adapter 는 자기 멀티모달 path 부재 (별 task) → 무조건 drop.
            // 후속 Gemini multimodal 지원 시 본 분기를 *provider_tag == Gemini
            // 일 때 wire 변환* 으로 확장 (같은 variant 재활용).
            LlmMessage::UserMultimodal { .. } => {
                seen_non_system = true;
                flush_pending(&mut contents, &mut pending_function_responses);
            }
            LlmMessage::Assistant { content } => {
                seen_non_system = true;
                flush_pending(&mut contents, &mut pending_function_responses);
                let parts = to_assistant_parts(content, &mut call_id_to_name)?;
                contents.push(model_parts_content(parts));
            }
        }
    }
    flush_pending(&mut contents, &mut pending_function_responses);
    Ok((system_parts, contents))
}

/// pending function_response parts 가 있으면 1 user Content 로 flush.
fn flush_pending(out: &mut Vec<Content>, pending: &mut Vec<Part>) {
    if !pending.is_empty() {
        let parts = std::mem::take(pending);
        out.push(Content {
            role: Some("user".into()),
            parts,
        });
    }
}

fn user_text_content(text: String) -> Content {
    Content {
        role: Some("user".into()),
        parts: vec![Part::Text {
            text,
            thought_signature: None,
        }],
    }
}

fn model_parts_content(parts: Vec<Part>) -> Content {
    Content {
        role: Some("model".into()),
        parts,
    }
}

/// `LlmContent::Assistant` 의 content vec → Gemini parts vec. ReasoningTrace 는
/// silent drop (Gemini API 비대응), ToolCall 의 arguments parse 실패는 hard
/// error.
///
/// FUG-110 — `LlmContent::ReasoningContext { Gemini, opaque_payload }` 가 *직전
/// Text/ToolCall part* 의 sibling `thought_signature` 필드에 *peek-ahead* 로
/// 매핑.
///
/// FUG-113 — provider_tag mismatch (Anthropic / OpenAI ReasoningContext) 는
/// 본 함수 진입 전 `filter_reasoning_context_for(.., Gemini)` 가 consume 단계
/// 에서 drop. 본 함수 안에서는 *모든 ReasoningContext 가 이미 Gemini* 인 상태
/// 도착 — `take_next_reasoning_context` 가 *순수 peek+take* 만.
fn to_assistant_parts(
    content: Vec<LlmContent>,
    call_id_to_name: &mut HashMap<ToolCallId, String>,
) -> Result<Vec<Part>, RequestBuildError> {
    let mut parts: Vec<Part> = Vec::new();
    let mut iter = filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).peekable();
    while let Some(c) = iter.next() {
        match c {
            LlmContent::Text { text } => {
                let sig = take_next_reasoning_context(&mut iter);
                parts.push(Part::Text {
                    text,
                    thought_signature: sig,
                });
            }
            // Gemini API 는 reasoning trace part 수신 경로 부재 — drop.
            LlmContent::ReasoningTrace { .. } => {}
            // 직전 매핑 없이 단독 도달한 ReasoningContext (filter 통과한 Gemini
            // 인 상황, sibling Text/ToolCall 없이 first element 인 경우) — drop.
            LlmContent::ReasoningContext { .. } => {}
            LlmContent::ToolCall {
                id,
                name,
                arguments,
            } => {
                let args: serde_json::Value = serde_json::from_str(&arguments).map_err(|e| {
                    RequestBuildError::AssistantToolArgsNotJson {
                        tool_name: name.clone(),
                        source: e,
                    }
                })?;
                let sig = take_next_reasoning_context(&mut iter);
                call_id_to_name.insert(id.clone(), name.clone());
                parts.push(Part::FunctionCall {
                    function_call: FunctionCall {
                        id: Some(id.0),
                        name,
                        args,
                    },
                    thought_signature: sig,
                });
            }
        }
    }
    Ok(parts)
}

/// 다음 item 이 `LlmContent::ReasoningContext` 면 consume 후
/// `Some(opaque_payload)` 반환. FUG-113 — 호출자가 본 함수 호출 전 filter wrapper
/// 로 *Gemini ReasoningContext 만* 통과 보장 → 본 함수는 provider_tag 검사
/// 부재 (모든 ReasoningContext 가 이미 Gemini 인 상태).
fn take_next_reasoning_context<I>(iter: &mut Peekable<I>) -> Option<String>
where
    I: Iterator<Item = LlmContent>,
{
    let is_context = matches!(iter.peek(), Some(LlmContent::ReasoningContext { .. }));
    if !is_context {
        return None;
    }
    match iter.next() {
        Some(LlmContent::ReasoningContext { opaque_payload, .. }) => Some(opaque_payload),
        _ => None,
    }
}

/// `LlmMessage::ToolResult` → `Part::FunctionResponse`. name 부재 시 →
/// 직전 Assistant `FunctionCall(id, name)` 에서 매핑 복원, 매칭 부재 시 "".
///
/// FUG-110 — `tr.call_id` 는 *raw id* (옛 `\u{1F}` separator 인코딩 폐기).
fn to_function_response_part(
    tr: ToolResult<String>,
    call_id_to_name: &HashMap<ToolCallId, String>,
) -> Part {
    let name = call_id_to_name
        .get(&tr.call_id)
        .cloned()
        .unwrap_or_default();
    Part::FunctionResponse {
        function_response: FunctionResponse {
            id: Some(tr.call_id.0.clone()),
            name,
            response: super::config::build_function_response_payload(tr.details, tr.is_error),
        },
    }
}
