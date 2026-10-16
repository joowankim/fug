//! 생성 옵션 wire 매핑 + system instruction 합성 + functionResponse payload 합성.
//!
//! - [`to_system_instruction`] — system parts 시퀀스 → wire `Content` (role 부재
//!   + `"\n\n"` join).
//! - [`build_generation_config`] — max_tokens / temperature / stop_sequences /
//!   thinking_config 중 하나라도 set 시 `Some(GenerationConfig)`.
//! - [`thinking_to_wire`] — `ThinkingLevel` → wire `ThinkingConfig` (FUG-82 D7-4
//!   매핑).
//! - [`build_function_response_payload`] — ToolResult details + is_error → wire
//!   `functionResponse.response` JSON 객체.

use fug_types::ThinkingLevel;

use crate::gemini::wire::{Content, GenerationConfig, Part, ThinkingConfig};

pub(super) fn to_system_instruction(parts: Vec<String>) -> Option<Content> {
    if parts.is_empty() {
        return None;
    }
    Some(Content {
        role: None,
        parts: vec![Part::Text {
            text: parts.join("\n\n"),
            thought_signature: None,
        }],
    })
}

pub(super) fn build_generation_config(
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    stop_sequences: Vec<String>,
    thinking_config: Option<ThinkingConfig>,
) -> Option<GenerationConfig> {
    if max_tokens.is_none()
        && temperature.is_none()
        && stop_sequences.is_empty()
        && thinking_config.is_none()
    {
        return None;
    }
    Some(GenerationConfig {
        max_output_tokens: max_tokens,
        temperature,
        stop_sequences,
        thinking_config,
    })
}

/// FUG-82 D7-4 — `LlmRequest.thinking: ThinkingLevel` → wire `thinkingConfig`
/// 매핑. FUG-79 D8 (`thinking 필드 자체 → 무시`) 의 *일부 뒤집음* (D7-5) —
/// Gemini 2.5 에서 `thinkingBudget` 으로 client 가 제어 가능.
///
/// - `Off` → `thinkingBudget: 0` (Gemini 2.5 Flash 가 thinking OFF. 2.5 Pro
///   는 `0` reject — Pro 분기는 별 task 의 변환 분기, 본 task 비범위).
/// - `Standard` → 부재 (Gemini default 인 dynamic thinking 에 위임).
/// - `Extended { budget_tokens }` → `thinkingBudget: budget_tokens`. `u32 → i32`
///   에서 overflow 시 `i32::MAX` 로 clamp (Gemini API 한도가 훨씬 작아
///   실 영향 0 — 방어적 fallback).
/// - 미래 variant (`#[non_exhaustive]`) — `None` 으로 안전 default (Gemini
///   default 위임).
pub(super) fn thinking_to_wire(level: ThinkingLevel) -> Option<ThinkingConfig> {
    match level {
        // FUG-82 *진단 임시 변경*: `Off → None` (wire 부재) 으로 매핑해서
        // Gemini default (dynamic thinking) 위임 효과를 검증한다. 응답이
        // 회복되면 D7-4 매핑을 본 형태로 확정한다. 회복되지 않으면 별
        // 원인 (모델 자체 동작 등) 으로 진단을 이어간다.
        ThinkingLevel::Off => None,
        ThinkingLevel::Standard => None,
        ThinkingLevel::Extended { budget_tokens } => Some(ThinkingConfig {
            thinking_budget: Some(i32::try_from(budget_tokens).unwrap_or(i32::MAX)),
        }),
        _ => None,
    }
}

/// `ToolResult.details` (raw string) + is_error → Gemini `functionResponse.
/// response` (JSON object). 관례적으로 `{"output": ...}` 또는
/// `{"error": ...}` 형식.
///
/// details 가 valid JSON 이면 그대로 wrap, 아니면 string 으로 wrap. JSON
/// parse 실패는 *에러 아님* — fug 의 `ToolResult.details: String` 은 임의
/// 텍스트 허용이라 raw text 도 자연.
pub(super) fn build_function_response_payload(
    details: String,
    is_error: bool,
) -> serde_json::Value {
    // Value::String(details) 는 단순 tuple 생성 (O(1)) 으로 lazy 평가 가치
    // 부재 — clippy `unnecessary_lazy_evaluations` 정합으로 unwrap_or.
    let inner: serde_json::Value = serde_json::from_str(&details)
        .unwrap_or(serde_json::Value::String(details));
    let key = if is_error { "error" } else { "output" };
    serde_json::json!({ key: inner })
}
