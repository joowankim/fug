//! errors-as-data 회귀 — Anthropic `Error` event + stream protocol 위반.
//!
//! ground-truth § 6 errors-as-data — Anthropic 의 `error` SSE event 와 spec
//! 위반 (예: active tool_use 없이 도착한 `input_json_delta`) 모두 panic 이
//! 아닌 `LlmError::Transport` 로 yield.

use rstest::rstest;

use super::fresh_state;
use crate::anthropic::stream::translate;
use crate::anthropic::wire::{ContentBlockDelta, ErrorBody, MessageEvent};
use fug_kernel::LlmError;

#[rstest]
fn input_json_delta_without_active_tool_use_returns_transport_error() {
    // arrange — defensive: tool_use block 없이 input_json_delta 도착.
    // Anthropic spec 위반 → § 6 errors-as-data.
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: "{}".into(),
            },
        },
    );

    // assert
    match out {
        Some(Err(LlmError::Transport { msg })) => {
            assert!(msg.contains("input_json_delta"));
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── Q20: error event ───────────────────────────────────────────

#[rstest]
fn q20_error_event_yields_transport_error_with_anthropic_prefix() {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::Error {
            error: ErrorBody {
                error_type: "overloaded_error".into(),
                message: "Overloaded".into(),
            },
        },
    );

    // assert
    match out {
        Some(Err(LlmError::Transport { msg })) => {
            assert!(msg.contains("anthropic stream error"));
            assert!(msg.contains("overloaded_error"));
            assert!(msg.contains("Overloaded"));
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}
