//! `translate` 회귀 테스트 — 책임별 sub-module 분리.
//!
//! - [`translate`] — text + tool + content_block delta + state reset 기저 경로.
//! - [`thinking`] — Anthropic thinking content (thinking_delta + signature_delta).
//! - [`done`] — `message_delta` 의 stop_reason 매핑 + usage 합산.
//! - [`error`] — `Error` event variant + Anthropic spec 위반 (`input_json_delta`
//!   without active tool_use).

use crate::anthropic::stream::StreamState;
use crate::anthropic::wire::{MessageEvent, MessageStartPayload};

mod done;
mod error;
mod thinking;
mod translate;

/// `StreamState::default()` 래핑 — test 가독성 보조.
pub(super) fn fresh_state() -> StreamState {
    StreamState::default()
}

/// `message_start` event fixture — id + input_tokens 시드용.
pub(super) fn message_start_event(id: &str, input_tokens: u32) -> MessageEvent {
    MessageEvent::MessageStart {
        message: MessageStartPayload {
            id: id.into(),
            role: "assistant".into(),
            content: Vec::new(),
            model: "claude-opus-4-7".into(),
            stop_reason: None,
            stop_sequence: None,
            usage: crate::anthropic::wire::Usage {
                input_tokens,
                output_tokens: 1,
            },
        },
    }
}
