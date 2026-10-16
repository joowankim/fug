//! Done 합성 회귀 — stop_reason 매핑 + usageMetadata 단독 chunk (FUG-82 D8) +
//! Done 멱등성 + FUG-82 D8 진단 chunk 모양 회귀.

use rstest::rstest;
use serde_json::json;

use crate::gemini::stream::translate;
use crate::gemini::wire::GenerateContentResponse;
use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{LlmStopReason, Usage};

use super::{final_chunk, fresh_state, function_call_chunk, text_chunk, usage};

// ─── stop_reason 매핑 ──────────────────────────────────────────

#[rstest]
fn final_chunk_with_stop_and_usage_yields_done_with_end_turn() {
    // arrange — 모든-in-one final chunk (Gemini 의 일반 종료 모양).
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("seed", None));

    let chunk = final_chunk(Some("STOP"), Some(usage(25, 42, 67)));

    // act
    let events = translate(&mut state, chunk);

    // assert
    assert_eq!(1, events.len());
    match &events[0] {
        Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            assert_eq!(
                Some(Usage {
                    input_tokens: 25,
                    output_tokens: 42,
                }),
                *usage,
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
fn stop_after_function_call_maps_to_tool_use_via_saw_function_call() {
    // arrange — functionCall chunk → final chunk (STOP). state.saw_function_call
    // = true → STOP 이 ToolUse 로 매핑.
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        function_call_chunk(Some("c1"), "f", json!({})),
    );

    // act
    let events = translate(&mut state, final_chunk(Some("STOP"), None));

    // assert
    match &events[0] {
        Ok(LlmStreamEvent::Done { stop_reason, .. }) => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
fn max_tokens_finish_reason_maps_to_max_tokens() {
    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));

    // act
    let events = translate(&mut state, final_chunk(Some("MAX_TOKENS"), None));

    // assert
    match &events[0] {
        Ok(LlmStreamEvent::Done { stop_reason, .. }) => {
            assert_eq!(LlmStopReason::MaxTokens, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
#[case::safety("SAFETY")]
#[case::recitation("RECITATION")]
#[case::other("OTHER")]
#[case::blocklist("BLOCKLIST")]
#[case::unknown("FUTURE_REASON")]
fn unknown_finish_reasons_fall_back_to_end_turn(#[case] raw: &str) {
    // arrange — 안전 차단 / unknown 의 경우 EndTurn 보수적 fallback.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));

    // act
    let events = translate(&mut state, final_chunk(Some(raw), None));

    // assert
    match &events[0] {
        Ok(LlmStreamEvent::Done { stop_reason, .. }) => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── usageMetadata 단독 chunk (FUG-82 D8) ──────────────────────

#[rstest]
fn usage_metadata_without_finish_reason_does_not_trigger_done() {
    // FUG-82 D8 — 명제 뒤집음. 기존 (`usageMetadata 단독 도착 시도 Done
    // emit`) 은 Anthropic 의 delta-style 패턴을 답습한 잘못된 가정이었고,
    // Gemini 의 cumulative usageMetadata 패턴에서 *첫 chunk 의 usage 도착
    // 시점에 stream 을 조기 종료*시키는 root cause 였다. 현 명제: usage
    // 단독 도착으로는 Done 을 emit 하지 않고 stream 의 finishReason 또는
    // 자연 종료를 기다린다.

    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));

    let chunk = GenerateContentResponse {
        candidates: Vec::new(),
        usage_metadata: Some(usage(10, 20, 30)),
        response_id: None,
    };

    // act
    let events = translate(&mut state, chunk);

    // assert — Done emit 부재. yield 0건 (chunk 안에 parts 없고
    // finishReason 도 없으므로).
    assert!(events.is_empty());
}

// ─── Done 멱등성 ───────────────────────────────────────────────

#[rstest]
fn done_emitted_only_once_even_if_finish_reason_arrives_twice() {
    // arrange — Done 이미 emit 됨.
    let mut state = fresh_state();
    let _ = translate(&mut state, text_chunk("", None));
    let _ = translate(&mut state, final_chunk(Some("STOP"), Some(usage(1, 2, 3))));
    assert!(state.done_emitted);

    // act — 이상한 trailing chunk (finishReason 또 등장).
    let events = translate(&mut state, final_chunk(Some("STOP"), None));

    // assert — Done 재 emit 안 함 (멱등).
    assert!(events.is_empty());
}

// ─── FUG-82 D8 진단 chunk 모양 회귀 ────────────────────────────

#[rstest]
fn six_chunks_with_cumulative_usage_and_final_finish_reason_yield_n_chunks_and_single_done() {
    // FUG-82 D8 — 진단에서 발견된 실제 Gemini 2.5 Flash 의 *전체 stream*
    // 모양 재현. 6 chunk 모두 cumulative usageMetadata 를 포함하고,
    // finishReason 은 마지막 chunk 에만 부착된다.
    //
    // 명제: 모든 chunk 의 text 가 yield + Done 은 마지막 chunk 의 finishReason
    // 도착 시점에 정확히 1회만 emit. Done.usage.output_tokens 는 마지막
    // chunk 의 cumulative candidatesTokenCount (231) 으로 매핑.
    //
    // 이 명제가 이전 구현에서는 깨졌다 — 첫 chunk 의 usageMetadata 단독
    // 도착이 Done 을 trigger 해서 stream 이 1 chunk 분량 (chunk #0 의
    // text 만) 만 yield되고 나머지 5 chunk 가 무시되었다.

    let mut state = fresh_state();
    let chunk_texts = [
        "피보나치 수열(Fibonacci sequence)은 이탈리아 수학자 레오나르도 피사노, 즉 피보",
        "나치에 의해 서양에 소개된 특별한 숫자 배열입니다.\n\n이 수열은 0과 1로 시작하거나, 때로는 1과 1로 시작하기도 합니다. 그 다음부터는 바로 앞의",
        " 두 숫자를 더해 다음 숫자를 만들어냅니다. 예를 들면, 0, 1, 1 (0+1), 2 (1+1), 3 (1+2), 5 (2+",
        "3), 8 (3+5), 13 (5+8) 식으로 계속됩니다.\n\n피보나치 수열은 해바라기 씨앗 배열, 소라 껍데기의 나선형, 식",
        "물의 가지 뻗기 등 자연 현상에서 빈번하게 발견됩니다. 아름다움과 균형의 상징인 황금비(Golden Ratio)와도 밀접한 관계가 있어 수학, 예술, 건축 등 다양한",
        " 분야에서 중요하게 다뤄집니다.",
    ];
    let cumulative_candidates = [29u32, 77, 125, 173, 221, 231];
    let response_id = "cEYcap_wPNijvr0Pss7r4QM";

    let mut all_events: Vec<Result<LlmStreamEvent, LlmError>> = Vec::new();
    for (idx, (text, &cum_tokens)) in chunk_texts.iter().zip(&cumulative_candidates).enumerate() {
        let finish_reason = if idx == chunk_texts.len() - 1 {
            Some("STOP")
        } else {
            None
        };
        let raw = serde_json::json!({
            "candidates": [{
                "content": {"role": "model", "parts": [{"text": text}]},
                "finishReason": finish_reason,
                "index": 0,
            }],
            "usageMetadata": {
                "promptTokenCount": 19,
                "candidatesTokenCount": cum_tokens,
                "totalTokenCount": 1017 + cum_tokens + 19,
                "thoughtsTokenCount": 1017,
            },
            "responseId": response_id,
        });
        let chunk: GenerateContentResponse =
            serde_json::from_value(raw).expect("deserialize");
        all_events.extend(translate(&mut state, chunk));
    }

    // assert — MessageStart 1 + Chunk 6 + Done 1 = 8 events.
    assert_eq!(8, all_events.len());

    match &all_events[0] {
        Ok(LlmStreamEvent::MessageStart { id }) => assert_eq!(response_id, id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }

    for (idx, expected_text) in chunk_texts.iter().enumerate() {
        match &all_events[idx + 1] {
            Ok(LlmStreamEvent::Chunk { delta }) => assert_eq!(expected_text, delta),
            other => panic!("expected Chunk at {idx}, got {other:?}"),
        }
    }

    match &all_events[7] {
        Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            // 마지막 chunk 의 candidatesTokenCount (231) 가 output_tokens.
            // cumulative 의 마지막 값이 곧 전체 응답의 token 수.
            assert_eq!(
                Some(Usage {
                    input_tokens: 19,
                    output_tokens: 231,
                }),
                *usage,
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[rstest]
fn first_chunk_with_text_and_cumulative_usage_does_not_emit_done() {
    // FUG-82 D8 — 진단에서 발견된 실제 Gemini 2.5 Flash 의 *첫 chunk*
    // 모양 재현. 본 chunk 는 text + cumulative usageMetadata 만 포함하고
    // finishReason 은 부재. 기존 구현은 usageMetadata 도착만으로 Done 을
    // emit 해서 stream 을 조기 종료시켰지만, 현 구현은 finishReason 부재
    // 시 Done 을 보류하고 후속 chunk 를 기다린다.
    //
    // 보장:
    // (1) wire 에서 `thoughtsTokenCount` 등 unknown field 가 silent
    //     ignore (UsageMetadata 에 deny_unknown_fields 부재 — 자연 동작
    //     으로 회귀).
    // (2) Done 이 emit 안 됨 — MessageStart + Chunk 둘만 yield. 후속
    //     chunk 의 finishReason 도착 또는 stream 자연 종료가 Done 의
    //     trigger.

    let mut state = fresh_state();
    let raw = serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "네, `ls"}]},
            "index": 0,
        }],
        "usageMetadata": {
            "promptTokenCount": 19,
            "candidatesTokenCount": 4,
            "totalTokenCount": 928,
            "promptTokensDetails": [{"modality": "TEXT", "tokenCount": 19}],
            "thoughtsTokenCount": 905,
            "serviceTier": "standard",
        },
        "modelVersion": "gemini-2.5-flash",
        "responseId": "ljQcavarO_WA2roPltuGqAY",
    });
    let chunk: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // act
    let events = translate(&mut state, chunk);

    // assert — 2 events: MessageStart + Chunk. Done 부재.
    assert_eq!(2, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::MessageStart { id }) if id.0 == "ljQcavarO_WA2roPltuGqAY"
    ));
    assert!(matches!(
        &events[1],
        Ok(LlmStreamEvent::Chunk { delta }) if delta == "네, `ls"
    ));
}
