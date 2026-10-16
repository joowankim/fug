//! OpenAI Responses API (`POST /v1/responses`) sub-module.
//!
//! o-series 모델 (o4-mini 권장) + reasoning items round-trip (γ path) +
//! text streaming + function calling. FUG-102 시드. FUG-103 에서 본 sub-module
//! 로 분리 (Chat Completions sub-module 의 형제).
//!
//! # 모듈 구조 (anthropic / gemini / chat_completions 패턴 정합)
//!
//! - `wire` — Responses API 의 전송 직렬화 모양 (serde derive only,
//!   crate-private).
//! - `request` — `fug_types::LlmRequest` → `wire::CreateResponseRequest`
//!   변환. 이전 응답의 reasoning items 를 snapshot 으로 동봉.
//! - `stream` — SSE event → `fug_kernel::LlmStreamEvent` translate
//!   (state machine + reasoning items accumulate).
//! - `client` — `OpenAIResponsesLlmClient` + Builder typestate (`NoApiKey` →
//!   `WithApiKey`) + `impl LlmClient`.

mod client;
mod request;
mod stream;
mod wire;

pub use client::{OpenAIResponsesLlmClient, OpenAIResponsesLlmClientBuilder};

// typestate markers — `OpenAIResponsesLlmClientBuilder<NoApiKey>` 시그니처
// 노출 위해서만 pub. 사용자가 직접 명명할 일 없음 → rustdoc 숨김. 미래 구현
// 변경 (e.g. PhantomData 분리) 시 semver-break 회피 완충.
#[doc(hidden)]
pub use client::{NoApiKey, WithApiKey};
