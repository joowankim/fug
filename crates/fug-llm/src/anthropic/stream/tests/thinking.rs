//! Anthropic thinking content 회귀 — `thinking_delta` + `signature_delta`.
//!
//! 두 delta 모두 `ReasoningTraceChunk` 로 mapping. `thinking_delta` 는 text
//! 채널(`delta`), `signature_delta` 는 signature 채널(`signature_delta`) 로
//! 채움 — 한 event 가 둘 다 채우지는 않음.

use rstest::rstest;

use super::fresh_state;
use crate::anthropic::stream::translate;
use crate::anthropic::wire::{ContentBlockDelta, MessageEvent};
use fug_kernel::LlmStreamEvent;

// ─── Q16: thinking_delta ────────────────────────────────────────

#[rstest]
fn q16_thinking_delta_yields_thinking_chunk_with_delta_only() {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ThinkingDelta {
                thinking: "considering".into(),
            },
        },
    );

    // assert
    match out {
        Some(Ok(LlmStreamEvent::ReasoningTraceChunk {
            delta,
            signature_delta,
        })) => {
            assert_eq!("considering", delta);
            assert_eq!(None, signature_delta);
        }
        other => panic!("expected ReasoningTraceChunk, got {other:?}"),
    }
}

// ─── Q17: signature_delta ───────────────────────────────────────

#[rstest]
fn q17_signature_delta_yields_reasoning_trace_chunk_with_empty_delta_and_signature() {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::SignatureDelta {
                signature: "abc123".into(),
            },
        },
    );

    // assert — delta="" (text 누적 없음), signature_delta=Some.
    match out {
        Some(Ok(LlmStreamEvent::ReasoningTraceChunk {
            delta,
            signature_delta,
        })) => {
            assert_eq!("", delta);
            assert_eq!(Some("abc123".to_string()), signature_delta);
        }
        other => panic!("expected ReasoningTraceChunk, got {other:?}"),
    }
}
