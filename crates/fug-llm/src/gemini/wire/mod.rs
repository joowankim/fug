//! Google Gemini REST API 의 *전송 직렬화 모양* — serde derive only.
//!
//! 본 모듈은 *비즈니스 로직 0* 가정 — `LlmRequest` ↔ `GenerateContentRequest`
//! 변환은 `request` 모듈, SSE chunk → `LlmStreamEvent` 변환은 `stream`
//! 모듈 책임. 본 모듈은 *wire 모양만* 정의.
//!
//! # 모양 출처
//!
//! Google AI Studio API 문서 (`POST {base}/v1beta/models/{model}:streamGenerateContent?alt=sse`).
//! Anthropic 의 internally tagged enum 패턴 대신 Gemini 는 *field 존재
//! 여부* 로 part 종류 구분 → `#[serde(untagged)]` enum 채용.
//!
//! # 누락 의도
//!
//! 현재 시드 — `safetySettings` / `cachedContent` / `responseSchema` / 멀티
//! 모달 `inlineData`/`fileData` 등 *fug 가 M1 에서 사용 안 하는* 필드 부재.
//! struct 들은 `#[serde(deny_unknown_fields)]` 안 부착이라 *응답에 알 수 없는
//! 필드* 도착해도 silent ignore (호환성 ↑).
//!
//! FUG-98 (2026-06-06) — `thoughtSignature` 는 `Part::FunctionCall` 안에
//! 흡수. gemini-3.x 가 functionCall part 에 sibling field 로 동봉하고 다음
//! turn 의 request 에 *required* 로 다시 동봉을 요구 — 누락 시 INVALID_ARGUMENT
//! 400.
//!
//! FUG-99 (2026-06-06) — `Part::Text` variant 에도 동일 sibling field 흡수.
//! gemini-3.x text part 는 *recommended-not-required* — 누락해도 400 부재.
//! Gemini doc § thought-signatures: "The final content part (text,
//! inlineData…) returned by the model may contain a `thought_signature`."
//! 다음 turn 의 request 에 동봉 권장 (reasoning 품질 보존). round-trip
//! 의 *마지막 model turn 한정 + reverse-position* 매핑은 `stream` /
//! `request` 모듈 책임.
//!
//! 모델 이름은 **URL path** (`models/{model}:streamGenerateContent`) 에
//! 들어감 → `GenerateContentRequest` body 에 `model` 필드 부재. `request`
//! 모듈이 URL 조립.
//!
//! # 모듈 구조 (FUG-117)
//!
//! 책임별 sub-module 분리:
//!
//! - [`request`] — `GenerateContentRequest` + 그 안 nested (`Content` /
//!   `Part` / `FunctionCall` / `FunctionResponse` / `Tool` /
//!   `FunctionDeclaration`).
//! - [`config`] — `GenerationConfig` + `ThinkingConfig`.
//! - [`response`] — `GenerateContentResponse` + `Candidate` +
//!   `UsageMetadata`.
//! - [`error`] — `ErrorResponse` + `ErrorBody`.
//!
//! 외부 path (`crate::gemini::wire::GenerateContentRequest` 등) 는 무변경
//! — 본 모듈에서 re-export.

pub(super) mod config;
pub(super) mod error;
pub(super) mod request;
pub(super) mod response;

#[cfg(test)]
mod tests;

// ─── Re-export — 외부 path 무변경 보장 ───────────────────────────────
//
// FUG-117 split 이전엔 모든 타입이 `crate::gemini::wire::*` 로 평탄 노출.
// sub-module 분리 후에도 외부 path (`super::wire::GenerateContentRequest`
// 등) 가 그대로 동작하도록 본 모듈에서 평탄 re-export.

#[allow(unused_imports)]
pub(super) use config::{GenerationConfig, ThinkingConfig};
#[allow(unused_imports)]
pub(super) use error::{ErrorBody, ErrorResponse};
#[allow(unused_imports)]
pub(super) use request::{
    Content, FunctionCall, FunctionDeclaration, FunctionResponse, GenerateContentRequest, Part,
    Tool,
};
#[allow(unused_imports)]
pub(super) use response::{Candidate, GenerateContentResponse, UsageMetadata};
