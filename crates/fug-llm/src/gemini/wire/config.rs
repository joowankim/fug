//! Generation config 모양 — `GenerationConfig` + `ThinkingConfig`.
//!
//! Gemini default 위임 + camelCase rename + `skip_serializing_if` 정책.
//! 자세한 결정은 부모 `wire` 모듈 doc-comment 참조.

use serde::Serialize;

/// `generationConfig` — temperature / maxOutputTokens / stopSequences /
/// thinkingConfig. 모두 optional, 부재 시 Gemini default 위임.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::gemini) struct GenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none", rename = "maxOutputTokens")]
    pub max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty", rename = "stopSequences")]
    pub stop_sequences: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "thinkingConfig")]
    pub thinking_config: Option<ThinkingConfig>,
}

/// `thinkingConfig` — Gemini 2.5 에서 client thinking budget 제어. FUG-79 D8
/// (`thinking 필드 자체 → 무시`) 의 결정을 *일부 뒤집음* (FUG-82 D7-5) — Gemini
/// 2.5 에서는 `thinkingBudget` 으로 client 제어 가능.
///
/// - `thinkingBudget: 0` — thinking OFF (Gemini 2.5 Flash 가 지원, 2.5 Pro
///   는 reject — Pro 분기는 별도 task).
/// - `thinkingBudget: > 0` — *최대* thinking token 한도 (`u32` 양수 범위).
/// - 부재 — Gemini default (dynamic).
///
/// `i32` 로 선택: Gemini API 에서 `-1` (auto) 도 의미. M1 시점에는
/// `-1` 을 client 에서 발화 안 함 (`ThinkingLevel::Standard` 는 *필드 부재*
/// 로 표현 — 동등 의미) — 그래서 `Option<i32>` 에는 *0 또는 양수* 만 발화.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::gemini) struct ThinkingConfig {
    #[serde(skip_serializing_if = "Option::is_none", rename = "thinkingBudget")]
    pub thinking_budget: Option<i32>,
}
