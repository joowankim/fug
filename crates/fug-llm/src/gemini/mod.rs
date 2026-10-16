//! Google Gemini API LlmClient adapter.
//!
//! Google AI Studio REST API (`POST {base}/v1beta/models/{model}:streamGenerateContent?alt=sse`)
//! 의 `LlmClient` impl. text streaming + function calling 지원.
//!
//! # 모듈 구조 (anthropic 패턴 정합)
//!
//! - `wire` — Gemini REST 의 전송 직렬화 모양 (serde derive only,
//!   crate-private).
//! - `request` — `fug_types::LlmRequest` → `wire::GenerateContentRequest`
//!   변환 (system extract, `functionDeclarations` 변환, schema 호환 fallback).
//! - `stream` — SSE chunk → `fug_kernel::LlmStreamEvent` translate
//!   (state machine + MessageStart 합성 + `usageMetadata` 마지막 chunk parse).
//! - `client` — `GeminiLlmClient` + Builder typestate (`NoApiKey` →
//!   `WithApiKey`) + `impl LlmClient`.
//!
//! # 모양 출처
//!
//! Google AI Studio API 문서 (`generativelanguage.googleapis.com/v1beta`).
//! Vertex AI 변종은 본 adapter 범위 밖 (별 task).

mod client;
mod request;
mod stream;
mod wire;

pub use client::{GeminiLlmClient, GeminiLlmClientBuilder};

// typestate markers — `GeminiLlmClientBuilder<NoApiKey>` 시그니처 노출
// 위해서만 pub. 사용자가 직접 명명할 일 없음 → rustdoc 숨김. 미래 구현
// 변경 (e.g. PhantomData 분리) 시 semver-break 회피 완충.
#[doc(hidden)]
pub use client::{NoApiKey, WithApiKey};
