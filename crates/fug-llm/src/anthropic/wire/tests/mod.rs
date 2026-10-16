//! `crate::anthropic::wire` 의 serde 회귀 테스트.
//!
//! sub-module 은 wire 모양의 책임 그룹별 분리:
//! - [`request`] — request body 직렬화 (assistant content block round-trip 포함)
//! - [`event`] — SSE event deserialize
//! - [`error`] — error envelope deserialize

mod error;
mod event;
mod request;
