//! state machine 회귀 — MessageStart 합성 + 빈 chunk 처리 + parts 부재 chunk
//! (FUG-94) + multi-event 한 chunk 정합.

use rstest::rstest;

use crate::gemini::stream::translate;
use crate::gemini::wire::{Candidate, Content, GenerateContentResponse, Part};
use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{LlmStopReason, Usage};

use super::{fresh_state, text_chunk, usage};

// ─── MessageStart 합성 ──────────────────────────────────────────

#[rstest]
fn first_chunk_emits_message_start_with_response_id() {
    // arrange
    let mut state = fresh_state();
    let chunk = text_chunk("hi", Some("resp_abc"));

    // act
    let events = translate(&mut state, chunk);

    // assert — MessageStart 먼저, 이어 Chunk.
    assert_eq!(2, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::MessageStart { id }) => assert_eq!("resp_abc", id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }
    match &events[1] {
        Ok(LlmStreamEvent::Chunk { delta }) => assert_eq!("hi", delta),
        other => panic!("expected Chunk, got {other:?}"),
    }
    assert!(state.sent_message_start);
}

#[rstest]
fn first_chunk_without_response_id_emits_message_start_with_empty_id() {
    // arrange — 구버전 Gemini 응답 (responseId 부재).
    let mut state = fresh_state();
    let chunk = text_chunk("hi", None);

    // act
    let events = translate(&mut state, chunk);

    // assert
    match &events[0] {
        Ok(LlmStreamEvent::MessageStart { id }) => assert_eq!("", id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }
}

#[rstest]
fn subsequent_chunks_do_not_re_emit_message_start() {
    // arrange — 첫 chunk 처리로 flag set.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("a", Some("r1")));

    // act — 두 번째 chunk.
    let events = translate(&mut state, text_chunk("b", Some("r2")));

    // assert — Chunk 만 1개.
    assert_eq!(1, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::Chunk { delta }) => assert_eq!("b", delta),
        other => panic!("expected Chunk, got {other:?}"),
    }
}

// ─── 빈 chunk ───────────────────────────────────────────────────

#[rstest]
fn chunk_without_candidates_and_without_usage_yields_only_message_start_on_first() {
    // arrange — 첫 chunk 가 candidates / usage 모두 부재 (이상한 Gemini
    // 변종 응답이지만 hard fail 안 함).
    let mut state = fresh_state();
    let chunk = GenerateContentResponse {
        candidates: Vec::new(),
        usage_metadata: None,
        response_id: Some("r".into()),
    };

    // act
    let events = translate(&mut state, chunk);

    // assert — MessageStart 만, Done 부재.
    assert_eq!(1, events.len());
    assert!(matches!(&events[0], Ok(LlmStreamEvent::MessageStart { .. })));
}

#[rstest]
fn empty_chunk_after_message_start_yields_no_events() {
    // arrange — MessageStart 이미 처리 후 빈 chunk.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("seed", None));

    // act
    let events = translate(
        &mut state,
        GenerateContentResponse {
            candidates: Vec::new(),
            usage_metadata: None,
            response_id: None,
        },
    );

    // assert
    assert!(events.is_empty());
}

// ─── FUG-94: parts 부재 chunk 회귀 ─────────────────────────────

#[rstest]
fn content_without_parts_yields_only_message_start_on_first() {
    // FUG-94 — Gemini 가 첫 chunk 로 role-only content 만 보낼 때 wire
    // 에서 빈 Vec default → translate 가 0 part iteration → MessageStart
    // 만 yield (첫 chunk 한정), Done 부재 (finishReason 부재). 본 chunk
    // 가 stream 흐름을 *끊지 않음* 명제.
    let mut state = fresh_state();
    let raw = serde_json::json!({
        "candidates": [{
            "content": {"role": "model"},
            "index": 0,
        }],
        "responseId": "rid_first",
    });
    let chunk: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // act
    let events = translate(&mut state, chunk);

    // assert — MessageStart 만, Done 부재.
    assert_eq!(1, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::MessageStart { id }) => assert_eq!("rid_first", id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }
    assert!(!state.done_emitted);
}

#[rstest]
fn mixed_stream_with_role_only_first_then_text_then_final_yields_full_sequence() {
    // FUG-94 — role-only 첫 chunk + text 중간 chunk + final chunk 의 전체
    // stream. 본 명제는 *parts 부재 chunk 가 후속 chunk 흐름을 끊지 않음*
    // — MessageStart + Chunk + Done 순서로 yield. 기존 구현은 첫 chunk 의
    // parse 실패로 client.rs 에서 transport error → stream 즉시 종료.
    let mut state = fresh_state();

    // chunk 1 — role-only.
    let chunk1: GenerateContentResponse = serde_json::from_value(serde_json::json!({
        "candidates": [{"content": {"role": "model"}, "index": 0}],
        "responseId": "rid_mixed",
    }))
    .expect("deserialize chunk1");
    // chunk 2 — text.
    let chunk2: GenerateContentResponse = serde_json::from_value(serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "hello"}]},
            "index": 0,
        }],
    }))
    .expect("deserialize chunk2");
    // chunk 3 — final.
    let chunk3: GenerateContentResponse = serde_json::from_value(serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": []},
            "finishReason": "STOP",
            "index": 0,
        }],
        "usageMetadata": {
            "promptTokenCount": 5,
            "candidatesTokenCount": 1,
            "totalTokenCount": 6,
        },
    }))
    .expect("deserialize chunk3");

    // act
    let mut all_events: Vec<Result<LlmStreamEvent, LlmError>> = Vec::new();
    all_events.extend(translate(&mut state, chunk1));
    all_events.extend(translate(&mut state, chunk2));
    all_events.extend(translate(&mut state, chunk3));

    // assert — 3 events: MessageStart + Chunk + Done.
    assert_eq!(3, all_events.len());
    match &all_events[0] {
        Ok(LlmStreamEvent::MessageStart { id }) => assert_eq!("rid_mixed", id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }
    match &all_events[1] {
        Ok(LlmStreamEvent::Chunk { delta }) => assert_eq!("hello", delta),
        other => panic!("expected Chunk, got {other:?}"),
    }
    match &all_events[2] {
        Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            assert_eq!(
                Some(Usage {
                    input_tokens: 5,
                    output_tokens: 1,
                }),
                *usage,
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── multi-event 한 chunk 정합 ─────────────────────────────────

#[rstest]
fn all_in_one_chunk_emits_message_start_chunk_and_done_in_order() {
    // arrange — 첫 chunk 가 text + finishReason + usageMetadata 동시 운반
    // (Gemini 의 짧은 응답에서 자연스러운 모양).
    let mut state = fresh_state();
    let chunk = GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![Part::Text {
                    text: "ok".into(),
                    thought_signature: None,
                }],
            },
            finish_reason: Some("STOP".into()),
            index: Some(0),
        }],
        usage_metadata: Some(usage(5, 1, 6)),
        response_id: Some("rid".into()),
    };

    // act
    let events = translate(&mut state, chunk);

    // assert — MessageStart + Chunk + Done 순서.
    assert_eq!(3, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::MessageStart { id }) if id.0 == "rid"
    ));
    assert!(matches!(
        &events[1],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "ok"
    ));
    match &events[2] {
        Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            assert_eq!(
                Some(Usage {
                    input_tokens: 5,
                    output_tokens: 1,
                }),
                *usage,
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}
