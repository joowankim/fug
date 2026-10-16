//! OpenAI Chat Completions API (`POST /v1/chat/completions`) sub-module.
//!
//! GPT family (gpt-4, gpt-4o, gpt-3.5-turbo 등) 의 자연 endpoint. Responses
//! API 와 wire 모양 / streaming event / reasoning 모델링 모두 다르므로 별
//! sub-module 로 분리 (자세히는 `super` 의 doc 참조). FUG-103 시드.
//!
//! # 모듈 구조 (anthropic / gemini / responses 패턴 정합)
//!
//! - `wire` — Chat Completions API 의 전송 직렬화 모양 (serde derive only,
//!   crate-private).
//! - `request` — `fug_types::LlmRequest` → `wire::ChatCompletionRequest` 변환
//!   (진행 중, 다음 commit).
//! - `stream` — `chat.completion.chunk` → `fug_kernel::LlmStreamEvent`
//!   translate (진행 중, 다음 commit).
//! - `client` — `OpenAIChatCompletionsLlmClient` + Builder typestate
//!   (`NoApiKey` → `WithApiKey`) + `impl LlmClient`.
//!
//! # Auth — ApiKey only (OAuth 진입 부재, FUG-132)
//!
//! 본 adapter 는 ApiKey 한정이다. Responses adapter 와 달리 `WithOauth`
//! typestate 가 없다 — ChatGPT OAuth 는 Codex backend (`backend-api/codex`)
//! 로만 진입하는데 이 backend 는 `/responses` 만 노출하고 `/chat/completions`
//! 는 지원하지 않기 때문 (`super` 의 doc 참조). 합류 제안 FUG-132 는 본 사실
//! 확인 후 WontFix.

mod client;
mod request;
mod stream;
mod wire;

pub use client::{OpenAIChatCompletionsLlmClient, OpenAIChatCompletionsLlmClientBuilder};

// typestate markers — `OpenAIChatCompletionsLlmClientBuilder<NoApiKey>`
// 시그니처 노출 위해서만 pub. 사용자가 직접 명명할 일 없음 → rustdoc 숨김.
#[doc(hidden)]
pub use client::{NoApiKey, WithApiKey};
