//! Anthropic Messages API 의 *전송 직렬화 모양* — serde derive only.
//!
//! 본 모듈은 *비즈니스 로직 0* 가정 — `LlmRequest` ↔ `MessageRequestBody`
//! 변환은 `request` 모듈, SSE event → `LlmStreamEvent` 변환은 `stream`
//! 모듈 책임. 본 모듈은 *wire 모양만* 정의.
//!
//! # 모양 출처
//!
//! Anthropic Messages API 문서 (`POST /v1/messages` + SSE streaming).
//! 모든 SSE event 는 `"type": "..."` 필드 보유 → `#[serde(tag = "type")]`
//! internally tagged enum 패턴 채용.
//!
//! # 누락 의도
//!
//! 현재 시드 — `cache_control` / `metadata` / `top_p` / 멀티모달 image
//! content 등 *fug 가 아직 사용 안 하는* 필드 부재. provider API 가
//! `#[serde(deny_unknown_fields)]` 안 부착이라 *응답에 알 수 없는 필드*
//! 도착해도 silent ignore (호환성 ↑).
//!
//! # sub-module 구조
//!
//! - [`request`] — `POST /v1/messages` 송신 body
//! - [`event`] — SSE streaming event
//! - [`error`] — HTTP/stream error envelope
//!
//! 외부 (`crate::anthropic::request` / `stream` / `client`) 는 `wire::*` 의
//! flat path 로 type 을 참조 — sub-module re-export 로 path 호환 보존.

mod error;
mod event;
mod request;

// 원래 file 형태 (`wire.rs`) 에서 모든 type 은 동일 모듈 정의라
// `wire::Foo` 가 그대로 reachable. directory 분리 후에도 *외부 path
// 무변경* 가정 보존을 위해 sub-module 의 모든 type 을 flat re-export.
// 일부 type 은 외부에서 *이름으로 import 되지 않고 destructure 로만
// 도달* 하지만 (예: `MessageDeltaPayload` 는 `MessageEvent::MessageDelta`
// pattern 안에서만 등장), import path 호환 보존을 위해 re-export 유지 →
// `unused_imports` 경고 묵음.
#[allow(unused_imports)]
pub(super) use error::{ErrorBody, ErrorResponse};
#[allow(unused_imports)]
pub(super) use event::{
    ContentBlockDelta, MessageDeltaPayload, MessageDeltaUsage, MessageEvent, MessageStartPayload,
    Usage,
};
pub(super) use request::{
    AssistantContentBlock, MessageRequestBody, RequestMessage, ThinkingConfig, ToolSchema,
    UserContent, UserContentBlock,
};

#[cfg(test)]
mod tests;
