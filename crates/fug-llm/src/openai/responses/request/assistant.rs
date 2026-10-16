//! Assistant 메시지 변환 + reasoning round-trip 의 복합 책임.
//!
//! Assistant 안 `Vec<LlmContent>` 가 wire `InputItem` array 로 변환되는
//! 복잡한 path 의 *모든 단계* 를 본 모듈이 격리:
//!
//! - text 연속 묶음 → 단일 `Message` 의 parts.
//! - `ToolCall` → `FunctionCall` (text 가 누적되어 있으면 flush 후 push).
//! - `ReasoningTrace` → silent drop (OpenAI 가 summary 를 input 으로 받지
//!   않음).
//! - `ReasoningContext { OpenAI, opaque_payload }` (FUG-111) → JSON 디코드
//!   후 `Reasoning` item 으로 *직전 위치* 에 push (text 가 누적되어 있으면
//!   flush 먼저).
//!
//! cross-provider mismatch (Gemini ReasoningContext 등) 는 호출처
//! (`build()` 안) 의 `filter_reasoning_context_for` 가 consume 단계에서 drop —
//! 본 모듈 진입 시점에는 *OpenAI ReasoningContext 만* 도착 보장.

use fug_types::LlmContent;

use crate::openai::responses::wire::{ContentPart, InputItem, MessageContent};

/// Assistant 메시지 안 `LlmContent` 를 InputItem 으로 변환. text parts 가
/// 연속될 때는 한 `Message` 안 parts 로 묶고, `ToolCall` 가 끼면 그 시점에
/// flush.
///
/// FUG-113 — `Iterator<Item = LlmContent>` 직접 받음 → 호출자 `filter_reasoning_
/// context_for(...)` chain 의 *collect 비용 부재* 자연.
pub(in crate::openai::responses) fn push_assistant_items(
    input: &mut Vec<InputItem>,
    content: impl Iterator<Item = LlmContent>,
) {
    let mut text_parts: Vec<ContentPart> = Vec::new();
    for c in content {
        match c {
            LlmContent::Text { text } => {
                text_parts.push(ContentPart::OutputText { text });
            }
            LlmContent::ToolCall {
                id,
                name,
                arguments,
            } => {
                flush_text_parts(input, &mut text_parts);
                input.push(InputItem::FunctionCall {
                    id: None,
                    call_id: id.0,
                    name,
                    arguments,
                });
            }
            LlmContent::ReasoningTrace { .. } => {
                // OpenAI 는 *summary 를 input 으로 받지 않음* — Anthropic 형
                // ReasoningTrace text 는 wire 에 표현 부재. silent drop.
            }
            LlmContent::ReasoningContext { opaque_payload, .. } => {
                // FUG-113 — provider_tag 검사는 호출처 filter 로 이동. 본
                // arm 진입 시점에는 *OpenAI ReasoningContext 만* 도착 보장.
                //
                // opaque_payload JSON 디코드 → `{id, encrypted_content}` 추출
                // 후 InputItem::Reasoning 으로 재구성. 디코드 실패 / id 부재
                // 시 silent drop (transcript 손상에 hard error 부적합).
                let Some((id, encrypted_content)) =
                    decode_reasoning_context_payload(&opaque_payload)
                else {
                    continue;
                };
                flush_text_parts(input, &mut text_parts);
                input.push(InputItem::Reasoning {
                    id,
                    summary: vec![],
                    encrypted_content,
                });
            }
        }
    }
    flush_text_parts(input, &mut text_parts);
}

/// FUG-111 — `LlmContent::ReasoningContext.opaque_payload` 의 JSON 디코드.
/// 형식: `{"id": "rs_...", "encrypted_content": "..."}` — id 는 *required*,
/// encrypted_content 는 *optional*. 디코드 실패 또는 id 부재 시 `None` (호출
/// 측에서 silent drop). FUG-111 D-1 권장 형식 정합.
fn decode_reasoning_context_payload(payload: &str) -> Option<(String, Option<String>)> {
    let parsed: serde_json::Value = serde_json::from_str(payload).ok()?;
    let id = parsed.get("id")?.as_str()?.to_string();
    let encrypted_content = parsed
        .get("encrypted_content")
        .and_then(|v| v.as_str())
        .map(String::from);
    Some((id, encrypted_content))
}

/// 누적된 text parts 를 단일 assistant `Message` 로 flush. 빈 vec 이면 no-op.
fn flush_text_parts(input: &mut Vec<InputItem>, text_parts: &mut Vec<ContentPart>) {
    if text_parts.is_empty() {
        return;
    }
    input.push(InputItem::Message {
        role: "assistant".into(),
        content: MessageContent::Parts(std::mem::take(text_parts)),
    });
}
