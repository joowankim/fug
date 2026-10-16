//! Anthropic API LlmClient adapter.
//!
//! Anthropic Messages API (`POST /v1/messages` + SSE streaming) 의
//! `LlmClient` impl. extended thinking + tool use 지원.
//!
//! # 모듈 구조
//!
//! - `wire` — Anthropic API 의 전송 직렬화 모양 (serde derive only,
//!   crate-private).
//! - `request` — `fug_types::LlmRequest` → `wire::MessageRequestBody`
//!   변환 (system extract, message group, tools parse, thinking option).
//! - `stream` — SSE event → `fug_kernel::LlmStreamEvent` translate
//!   (state machine).
//! - `client` — `AnthropicLlmClient` + Builder typestate
//!   (`NoApiKey` → `WithApiKey`) + `impl LlmClient`.

mod client;
mod request;
mod stream;
mod wire;

pub use client::{AnthropicLlmClient, AnthropicLlmClientBuilder};

// typestate markers — `AnthropicLlmClientBuilder<NoApiKey>` 시그니처 노출
// 위해서만 pub. 사용자가 직접 명명할 일 없음 → rustdoc 숨김. 미래 구현
// 변경 (e.g. PhantomData 분리) 시 semver-break 회피 완충.
#[doc(hidden)]
pub use client::{NoApiKey, WithApiKey};
