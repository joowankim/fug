//! Part 변환 회귀 — text part / functionCall part / thoughtSignature 외부
//! 표면화 (FUG-110) / functionResponse silent skip.

use rstest::rstest;
use serde_json::json;

use crate::gemini::stream::translate;
use crate::gemini::wire::{Candidate, Content, FunctionResponse, GenerateContentResponse, Part};
use fug_kernel::LlmStreamEvent;
use fug_types::ProviderId;

use super::{
    fresh_state, function_call_chunk, function_call_chunk_with_signature, text_chunk,
    text_chunk_with_signature,
};

// ─── text chunk ────────────────────────────────────────────────

#[rstest]
fn text_part_yields_chunk_with_delta() {
    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("first", None)); // consume MessageStart
    let chunk = text_chunk("Hello", None);

    // act
    let events = translate(&mut state, chunk);

    // assert
    assert_eq!(1, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "Hello"
    ));
}

#[rstest]
fn multiple_text_parts_in_one_chunk_yield_multiple_chunks() {
    // arrange — Gemini 가 한 chunk 안 text part 여러 개로 나누는 변종 응답.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("seed", None));
    let chunk = GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![
                    Part::Text {
                        text: "A".into(),
                        thought_signature: None,
                    },
                    Part::Text {
                        text: "B".into(),
                        thought_signature: None,
                    },
                ],
            },
            finish_reason: None,
            index: Some(0),
        }],
        usage_metadata: None,
        response_id: None,
    };

    // act
    let events = translate(&mut state, chunk);

    // assert
    assert_eq!(2, events.len());
    assert!(matches!(&events[0], Ok(LlmStreamEvent::Chunk { delta }) if delta == "A"));
    assert!(matches!(&events[1], Ok(LlmStreamEvent::Chunk { delta }) if delta == "B"));
}

// ─── functionCall chunk ────────────────────────────────────────

#[rstest]
fn function_call_part_yields_tool_call_chunk_with_name_and_args_atomically() {
    // arrange — Gemini 의 functionCall 은 atomic delivery (anthropic 처럼
    // name 과 args 분리 stream 안 함) → 한 ToolCallChunk 에 둘 다 set.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None)); // MessageStart consume
    let chunk = function_call_chunk(Some("call_42"), "search", json!({"q": "rust"}));

    // act
    let events = translate(&mut state, chunk);

    // assert
    assert_eq!(1, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        }) => {
            assert_eq!("call_42", id.0);
            assert_eq!(Some("search".to_string()), *name_delta);
            let args = args_delta.as_deref().expect("args present");
            let parsed: serde_json::Value = serde_json::from_str(args).expect("valid JSON");
            assert_eq!(json!({"q": "rust"}), parsed);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    // saw_function_call flag set.
    assert!(state.saw_function_call);
}

#[rstest]
fn function_call_without_id_yields_tool_call_chunk_with_synthesized_id() {
    // FUG-88 — 본 명제는 *정정*. 이전 명제 (`assert_eq!("", id.0)`) 는
    // Gemini 가 functionCall 에 id 를 안 보내는 contract 를 그대로 흘려
    // wire 의 functionResponse.id = "" 가 합성되도록 했고, 그 결과 Gemini
    // API 가 빈 id 를 간헐적으로 invalid 로 거부하는 race 양상을 일으켰다
    // (재현: 2026-06-02 chat_20260602_115922_760a.jsonl). 정정된 명제:
    // id 부재 시 adapter 가 *비어 있지 않은* 합성 id (counter 기반) 를
    // 발화해서 transcript 안 의미 있는 ToolCallId 보장 + wire 의
    // round-trip 매칭 보장.

    // arrange — Gemini 가 id 를 안 보내는 case (실 contract 그대로).
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let chunk = function_call_chunk(None, "search", json!({}));

    // act
    let events = translate(&mut state, chunk);

    // assert — 합성된 id 가 비어 있지 않음.
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => {
            assert!(
                !id.0.is_empty(),
                "synthesized id must not be empty (got {:?})",
                id.0,
            );
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
}

#[rstest]
fn multiple_function_calls_without_id_synthesize_distinct_ids() {
    // FUG-88 — 같은 stream 안 functionCall part 가 둘 이상 도착하면 합성
    // id 가 *서로 다름*. 같은 turn 안 multi-tool call 시나리오에서 fug-kernel
    // 의 `accumulate_tool_call` 이 같은 id 의 chunk 를 같은 block 으로
    // 압축하는 path 와 정합 — distinct id 로 별 ToolCallBlock 분리되어
    // tool_result 매칭 안 1:1 보존.

    // arrange — 같은 stream 안 두 functionCall part (id 부재).
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));

    // act — 두 chunk 연속 translate.
    let first_call_events = translate(&mut state, function_call_chunk(None, "f1", json!({})));
    let second_call_events = translate(&mut state, function_call_chunk(None, "f2", json!({})));

    // assert — 두 ToolCallChunk 의 id 가 *비어 있지 않고 서로 다름*.
    let first_id = match &first_call_events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => id.0.clone(),
        other => panic!("expected ToolCallChunk, got {other:?}"),
    };
    let second_id = match &second_call_events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => id.0.clone(),
        other => panic!("expected ToolCallChunk, got {other:?}"),
    };
    assert!(!first_id.is_empty());
    assert!(!second_id.is_empty());
    assert_ne!(
        first_id, second_id,
        "synthesized ids for distinct calls must differ",
    );
}

#[rstest]
fn function_call_with_thought_signature_emits_tool_call_chunk_then_reasoning_context_chunk() {
    // FUG-110 — gemini-3.x 에서 functionCall part 의 sibling 으로
    // thoughtSignature 도착. 외부 표면화: ToolCallChunk (raw id 만) +
    // ReasoningContextChunk { Gemini, sig } 두 event 발화. 옛 `\u{1F}`
    // separator 인코딩 폐기.

    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let chunk = function_call_chunk_with_signature(
        Some("call_3x"),
        "search",
        json!({"q": "rust"}),
        Some("sig_blob"),
    );

    // act
    let events = translate(&mut state, chunk);

    // assert — 두 event: ToolCallChunk(raw id) + ReasoningContextChunk(Gemini, sig).
    assert_eq!(2, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => {
            assert_eq!("call_3x", id.0);
            assert!(!id.0.contains('\u{1F}'), "separator must not appear in raw id");
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[1] {
        Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) => {
            assert_eq!(ProviderId::Gemini, *provider_tag);
            assert_eq!("sig_blob", opaque_payload);
        }
        other => panic!("expected ReasoningContextChunk, got {other:?}"),
    }
}

#[rstest]
fn function_call_without_thought_signature_yields_plain_id() {
    // FUG-98 — gemini-2.5 또는 gemini-3.x 의 parallel call 두 번째
    // 이후 part: sig 부재 → encode 진입 안 함, raw id 그대로
    // (separator 부재). 기존 path 회귀 보존.

    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let chunk = function_call_chunk_with_signature(
        Some("call_25"),
        "search",
        json!({}),
        None,
    );

    // act
    let events = translate(&mut state, chunk);

    // assert — ToolCallId 에 raw id 만, separator 부재.
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => {
            assert_eq!("call_25", id.0);
            assert!(
                !id.0.contains('\u{1F}'),
                "no signature separator expected (got {:?})",
                id.0,
            );
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
}

#[rstest]
fn function_call_without_id_and_with_signature_synthesizes_id_then_emits_reasoning_context() {
    // FUG-110 — 방어적 회귀: id 부재 + sig 도착 시나리오. 합성 id
    // (`fug_call_N`) 와 sig 가 *별 event* 로 분리: ToolCallChunk(fug_call_0) +
    // ReasoningContextChunk(Gemini, sig).

    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let chunk = function_call_chunk_with_signature(
        None,
        "search",
        json!({}),
        Some("sig_v"),
    );

    // act
    let events = translate(&mut state, chunk);

    // assert — 합성 id + 별 ReasoningContextChunk.
    assert_eq!(2, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => {
            assert_eq!("fug_call_0", id.0);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[1] {
        Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) => {
            assert_eq!(ProviderId::Gemini, *provider_tag);
            assert_eq!("sig_v", opaque_payload);
        }
        other => panic!("expected ReasoningContextChunk, got {other:?}"),
    }
}

#[rstest]
fn function_call_with_provider_id_uses_provider_id_verbatim() {
    // FUG-88 — Gemini 가 (현 contract 아니지만 *향후 / 다른 endpoint* 에서)
    // functionCall 에 id 를 보내면 그 값을 그대로 사용. 합성 id path 는
    // *id 부재일 때만* 진입.

    // arrange — id 를 보내는 case.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let chunk = function_call_chunk(Some("provider_xyz"), "search", json!({}));

    // act
    let events = translate(&mut state, chunk);

    // assert — provider id 그대로.
    match &events[0] {
        Ok(LlmStreamEvent::ToolCallChunk { id, .. }) => {
            assert_eq!("provider_xyz", id.0);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
}

// ─── FUG-99: text part 의 thoughtSignature state 보관 ──────────

#[rstest]
fn text_part_with_thought_signature_emits_chunk_then_reasoning_context_chunk() {
    // FUG-110 — text part 의 sibling 으로 thoughtSignature 도착. 외부 표면화:
    // Chunk(text) + ReasoningContextChunk(Gemini, sig) 두 event 발화. fug-kernel
    // stream_assistant 가 ContentBlock::Text + ContentBlock::ReasoningContext
    // 별 block 으로 push → transcript 에 자연 보존.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None)); // consume MessageStart

    // act
    let events = translate(&mut state, text_chunk_with_signature("answer", Some("sig_t")));

    // assert — 두 event 발화.
    assert_eq!(2, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "answer"
    ));
    match &events[1] {
        Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) => {
            assert_eq!(ProviderId::Gemini, *provider_tag);
            assert_eq!("sig_t", opaque_payload);
        }
        other => panic!("expected ReasoningContextChunk, got {other:?}"),
    }
}

#[rstest]
fn text_part_without_thought_signature_emits_only_chunk() {
    // FUG-110 — sig 부재 text part 는 Chunk 한 event 만 (ReasoningContextChunk
    // 무발화). 옛 path 의 *None entry push* 패턴 폐기.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None)); // consume MessageStart

    // act
    let events = translate(&mut state, text_chunk_with_signature("plain", None));

    // assert — Chunk 만, ReasoningContextChunk 무발화.
    assert_eq!(1, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "plain"
    ));
}

#[rstest]
fn multiple_text_parts_emit_paired_reasoning_context_chunks_for_each_signature() {
    // FUG-110 — N 개 text part 도착 시 *sig 가 있는 part 만* ReasoningContextChunk
    // 발화. 옛 path 의 reverse-position 매핑 폐기 — sequence 보존은 *event 발화
    // 순서* + *Chunk 와 ReasoningContextChunk 의 직후 쌍* 패턴으로 자연.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None)); // consume MessageStart

    // act — 3 chunk 연속 translate.
    let events_a = translate(&mut state, text_chunk_with_signature("alpha", None));
    let events_b = translate(&mut state, text_chunk_with_signature("beta", None));
    let events_g = translate(
        &mut state,
        text_chunk_with_signature("gamma", Some("sig_final")),
    );

    // assert — alpha, beta 는 Chunk 만, gamma 는 Chunk + ReasoningContextChunk.
    assert_eq!(1, events_a.len());
    assert_eq!(1, events_b.len());
    assert_eq!(2, events_g.len());
    match &events_g[1] {
        Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) => {
            assert_eq!(ProviderId::Gemini, *provider_tag);
            assert_eq!("sig_final", opaque_payload);
        }
        other => panic!("expected ReasoningContextChunk, got {other:?}"),
    }
}

// ─── functionResponse part 방어 처리 ───────────────────────────

#[rstest]
fn function_response_part_in_chunk_is_silently_skipped() {
    // arrange — response stream 에 functionResponse 가 도착하면 안 되는
    // 상황이지만 silent skip (hard error 아님). 다른 정상 part 는 정상 처리.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));

    let chunk = GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![
                    Part::FunctionResponse {
                        function_response: FunctionResponse {
                            id: Some("x".into()),
                            name: "f".into(),
                            response: json!({}),
                        },
                    },
                    Part::Text {
                        text: "after".into(),
                        thought_signature: None,
                    },
                ],
            },
            finish_reason: None,
            index: Some(0),
        }],
        usage_metadata: None,
        response_id: None,
    };

    // act
    let events = translate(&mut state, chunk);

    // assert — text part 만 yield, functionResponse 는 skip.
    assert_eq!(1, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "after"
    ));
}
