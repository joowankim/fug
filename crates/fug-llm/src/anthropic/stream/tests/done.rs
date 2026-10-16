//! `message_delta` 의 `Done` yield 회귀 — stop_reason 매핑 + usage 합산.
//!
//! Anthropic 의 `message_delta.usage.output_tokens` + `message_start.usage
//! .input_tokens` (state seed) 를 합쳐 단 한 번 `Done` yield. `stop_reason`
//! 매핑 4종 + unknown 보수적 default (`EndTurn`).

use rstest::rstest;

use super::{fresh_state, message_start_event};
use crate::anthropic::stream::translate;
use crate::anthropic::wire::{MessageDeltaPayload, MessageDeltaUsage, MessageEvent};
use fug_kernel::LlmStreamEvent;
use fug_types::{LlmStopReason, Usage};

// ─── Q18: message_delta → Done ──────────────────────────────────

#[rstest]
fn q18_message_delta_with_end_turn_yields_done_with_combined_usage() {
    // arrange — message_start 가 input_tokens=25 시드.
    let mut state = fresh_state();
    let _ = translate(&mut state, message_start_event("m", 25));

    // act
    let out = translate(
        &mut state,
        MessageEvent::MessageDelta {
            delta: MessageDeltaPayload {
                stop_reason: Some("end_turn".into()),
                stop_sequence: None,
            },
            usage: MessageDeltaUsage { output_tokens: 42 },
        },
    );

    // assert — Done(EndTurn) + usage 합산 (input=25 from start, output=42 from delta).
    match out {
        Some(Ok(LlmStreamEvent::Done { stop_reason, usage })) => {
            assert_eq!(LlmStopReason::EndTurn, stop_reason);
            assert_eq!(
                Some(Usage {
                    input_tokens: 25,
                    output_tokens: 42,
                }),
                usage,
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
#[case::end_turn("end_turn", LlmStopReason::EndTurn)]
#[case::max_tokens("max_tokens", LlmStopReason::MaxTokens)]
#[case::tool_use("tool_use", LlmStopReason::ToolUse)]
#[case::stop_sequence("stop_sequence", LlmStopReason::StopSequence)]
fn message_delta_maps_each_known_stop_reason(
    #[case] raw: &str,
    #[case] expected: LlmStopReason,
) {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::MessageDelta {
            delta: MessageDeltaPayload {
                stop_reason: Some(raw.into()),
                stop_sequence: None,
            },
            usage: MessageDeltaUsage { output_tokens: 1 },
        },
    );

    // assert
    match out {
        Some(Ok(LlmStreamEvent::Done { stop_reason, .. })) => {
            assert_eq!(expected, stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
fn message_delta_unknown_stop_reason_falls_back_to_end_turn() {
    // arrange — Anthropic 가 미래에 새 stop_reason 추가 시점의 보수적 default.
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::MessageDelta {
            delta: MessageDeltaPayload {
                stop_reason: Some("future_reason".into()),
                stop_sequence: None,
            },
            usage: MessageDeltaUsage { output_tokens: 0 },
        },
    );

    // assert
    match out {
        Some(Ok(LlmStreamEvent::Done { stop_reason, .. })) => {
            assert_eq!(LlmStopReason::EndTurn, stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}
