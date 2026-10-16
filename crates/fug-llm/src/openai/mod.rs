//! OpenAI provider adapter — Responses API + Chat Completions API.
//!
//! 두 endpoint 의 wire 모양 / streaming event / reasoning 모델링이 모두 다르다.
//! 한 client 안에서 model ID heuristic 으로 endpoint 분기 (e.g.
//! `starts_with("gpt-")` ? chat : responses) 하면 fragile 한 경로가 박혀
//! 신모델 (`gpt-4o-realtime`, `chatgpt-4o-latest` 등) 의 분기가 모호해진다.
//! 따라서 *별 client 로 분리* — 사용자가 명시적으로 둘 중 하나를 선택.
//!
//! # 두 endpoint 의 차이 요약
//!
//! | 축 | Responses API | Chat Completions API |
//! |---|---|---|
//! | Endpoint | `POST /v1/responses` | `POST /v1/chat/completions` |
//! | Input | `input: Vec<InputItem>` (item 마다 `type` 분기) | `messages: Vec<ChatMessage>` (`role` 분기, flat) |
//! | Tools wire | `[{type: "function", name, description, parameters}]` (flat) | `[{type: "function", function: {name, description, parameters}}]` (nested) |
//! | Streaming | `type: "response.X"` semantic event 분기 | 단일 `chat.completion.chunk` 안 `delta` 부분 모양 분기 |
//! | Reasoning round-trip | O (`reasoning` item + `encrypted_content`) | X (모델링 부재) |
//! | Stop signal | `response.completed` event | `data: [DONE]` sentinel |
//! | 최적 모델 | o-series (o4-mini 등) | GPT family (gpt-4, gpt-4o, gpt-3.5-turbo) |
//! | Auth 진입 | ApiKey + OAuth (Codex backend, FUG-127) | ApiKey only (FUG-132 참조) |
//!
//! # ChatGPT OAuth (Codex backend) 가 Responses 한정인 이유 (FUG-132)
//!
//! ChatGPT subscription 토큰은 `chatgpt.com/backend-api/codex` 로만 진입한다.
//! 이 backend 는 `/responses` *만* 노출한다 — `/chat/completions` path 는
//! 존재한 적이 없다. Codex 의 `chat/completions` (wire_api = "chat") 흐름은
//! API key 기반 커스텀 provider 전용이었고, upstream 은 이를 2026-02-01 자로
//! 완전 제거했다 (openai/codex#7782). 따라서 `chat_completions` adapter 에는
//! OAuth 진입을 합류시킬 자리가 물리적으로 없다 — FUG-132 (Responses 의
//! OAuth 합류 FUG-127 의 sibling 제안) 는 본 사실 확인 후 WontFix 로 종결.
//!
//! # Sub-module 구조 (anthropic / gemini 패턴 정합)
//!
//! 각 sub-module 은 `wire` / `request` / `stream` / `client` 4 파일:
//!
//! - [`responses`] — FUG-102 시드, o-series + reasoning items round-trip.
//! - `chat_completions` — FUG-103 시드 (진행 중). GPT family + Chat Completions
//!   wire.
//!
//! 공유 utility (HTTP error envelope, `format_http_error`) 는 `error` 모듈
//! (crate-private).
//!
//! 산출 안 함 (별 task):
//! - 멀티모달 (image_url, audio).
//! - structured output (`response_format: json_schema`).
//! - Assistants API / Threads.

pub mod auth;
mod error;

pub mod chat_completions;
pub mod responses;

pub use auth::{AuthError, OpenAiAuthMode};

pub use chat_completions::{
    OpenAIChatCompletionsLlmClient, OpenAIChatCompletionsLlmClientBuilder,
};
pub use responses::{OpenAIResponsesLlmClient, OpenAIResponsesLlmClientBuilder};
