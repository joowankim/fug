//! Stream chunk / response body deserialize 회귀.

use rstest::rstest;
use serde_json::json;

use crate::gemini::wire::request::Part;
use crate::gemini::wire::response::GenerateContentResponse;

// ─── Stream chunk deserialize ───────────────────────────────────

#[rstest]
fn response_deserialize_text_only_candidate() {
    // arrange — 중간 chunk: 텍스트 part, finishReason 부재.
    let raw = json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "Hello"}]},
            "index": 0,
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(1, resp.candidates.len());
    let cand = &resp.candidates[0];
    assert_eq!(Some("model".into()), cand.content.role);
    assert_eq!(None, cand.finish_reason);
    assert_eq!(Some(0), cand.index);
    match &cand.content.parts[0] {
        Part::Text { text, .. } => assert_eq!("Hello", text),
        other => panic!("expected Text, got {other:?}"),
    }
    assert!(resp.usage_metadata.is_none());
}

#[rstest]
fn response_deserialize_function_call_candidate_with_id() {
    // arrange — model 이 발화한 functionCall. Gemini 3+ 의 id 필드 포함.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{"functionCall": {
                    "id": "call_42",
                    "name": "search",
                    "args": {"q": "rust"},
                }}],
            },
            "finishReason": "STOP",
            "index": 0,
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    let cand = &resp.candidates[0];
    assert_eq!(Some("STOP".into()), cand.finish_reason);
    match &cand.content.parts[0] {
        Part::FunctionCall { function_call, .. } => {
            assert_eq!(Some("call_42".to_string()), function_call.id);
            assert_eq!("search", function_call.name);
            assert_eq!(json!({"q": "rust"}), function_call.args);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

#[rstest]
fn response_deserialize_function_call_part_with_thought_signature() {
    // FUG-98 — gemini-3.x 응답 모양: functionCall part 의 sibling 으로
    // thoughtSignature 동봉. wire 가 흡수 + Part::FunctionCall.thought_signature
    // 에 보존 명제.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{
                    "functionCall": {
                        "id": "call_3x",
                        "name": "search",
                        "args": {"q": "rust"},
                    },
                    "thoughtSignature": "sig_blob_abc",
                }],
            },
            "finishReason": "STOP",
            "index": 0,
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    match &resp.candidates[0].content.parts[0] {
        Part::FunctionCall {
            function_call,
            thought_signature,
        } => {
            assert_eq!(Some("call_3x".to_string()), function_call.id);
            assert_eq!("search", function_call.name);
            assert_eq!(Some("sig_blob_abc".to_string()), *thought_signature);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

#[rstest]
fn response_deserialize_function_call_part_without_thought_signature() {
    // FUG-98 — gemini-2.5 응답 모양 (또는 gemini-3.x 의 parallel call 두
    // 번째 이후 part): thoughtSignature 부재. None default 회귀.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{
                    "functionCall": {
                        "id": "call_25",
                        "name": "search",
                        "args": {},
                    },
                }],
            },
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    match &resp.candidates[0].content.parts[0] {
        Part::FunctionCall {
            function_call,
            thought_signature,
        } => {
            assert_eq!(Some("call_25".to_string()), function_call.id);
            assert_eq!(None, *thought_signature);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

// ─── FUG-99: text part 의 thoughtSignature deserialize ──────────────

#[rstest]
fn response_deserialize_text_part_with_thought_signature() {
    // FUG-99 — gemini-3.x 응답 모양: text part 의 sibling 으로 thoughtSignature
    // 동봉. wire 가 흡수하고 Part::Text.thought_signature 에 보존하는 명제.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{
                    "text": "Here is the answer.",
                    "thoughtSignature": "sig_text_abc",
                }],
            },
            "finishReason": "STOP",
            "index": 0,
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    match &resp.candidates[0].content.parts[0] {
        Part::Text {
            text,
            thought_signature,
        } => {
            assert_eq!("Here is the answer.", text);
            assert_eq!(Some("sig_text_abc".to_string()), *thought_signature);
        }
        other => panic!("expected Text, got {other:?}"),
    }
}

#[rstest]
fn response_deserialize_text_part_without_thought_signature() {
    // FUG-99 — gemini-2.5 응답 모양 (text part 의 sibling sig 부재). None
    // default 회귀 보존.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{"text": "Plain text response."}],
            },
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    match &resp.candidates[0].content.parts[0] {
        Part::Text {
            text,
            thought_signature,
        } => {
            assert_eq!("Plain text response.", text);
            assert_eq!(None, *thought_signature);
        }
        other => panic!("expected Text, got {other:?}"),
    }
}

#[rstest]
fn response_deserialize_function_call_candidate_without_id() {
    // arrange — 구버전 응답 (id 부재). Option::None 으로 deserialize.
    let raw = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{"functionCall": {"name": "search", "args": {}}}],
            },
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    match &resp.candidates[0].content.parts[0] {
        Part::FunctionCall { function_call, .. } => {
            assert_eq!(None, function_call.id);
            assert_eq!("search", function_call.name);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

#[rstest]
fn response_deserialize_final_chunk_with_usage_metadata() {
    // arrange — stream 마지막 chunk: usageMetadata 포함, candidates 빈 가능
    // (또는 finishReason 만).
    let raw = json!({
        "candidates": [{
            "content": {"role": "model", "parts": []},
            "finishReason": "STOP",
            "index": 0,
        }],
        "usageMetadata": {
            "promptTokenCount": 25,
            "candidatesTokenCount": 42,
            "totalTokenCount": 67,
        },
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    let usage = resp.usage_metadata.expect("usage_metadata present");
    assert_eq!(25, usage.prompt_token_count);
    assert_eq!(42, usage.candidates_token_count);
    assert_eq!(67, usage.total_token_count);
    assert_eq!(Some("STOP".into()), resp.candidates[0].finish_reason);
}

#[rstest]
fn response_deserialize_usage_metadata_defaults_missing_fields_to_zero() {
    // arrange — usageMetadata 의 부분 응답 (Gemini 가 thinking 등 부가
    // 정보 추가 시 candidates_token 만 보고 promptTokenCount 누락 등의
    // 변형 응답 대비).
    let raw = json!({
        "usageMetadata": {"totalTokenCount": 100},
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert — 누락 필드 0 default.
    let usage = resp.usage_metadata.expect("present");
    assert_eq!(0, usage.prompt_token_count);
    assert_eq!(0, usage.candidates_token_count);
    assert_eq!(100, usage.total_token_count);
}

#[rstest]
fn response_deserialize_extracts_response_id_when_present() {
    // arrange — Gemini 2.5+ 의 responseId 필드.
    let raw = json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "hi"}]},
        }],
        "responseId": "resp_abc",
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(Some("resp_abc".to_string()), resp.response_id);
}

#[rstest]
fn response_deserialize_response_id_absent_defaults_to_none() {
    // arrange — 구버전 응답 (responseId 부재).
    let raw = json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "hi"}]},
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(None, resp.response_id);
}

#[rstest]
fn response_deserialize_content_without_parts_yields_empty_vec() {
    // FUG-94 — Gemini 가 role-only chunk (예: stream 첫 chunk) 를 보낼 때
    // `content.parts` 가 부재. 기존은 serde 의 *missing field `parts`*
    // 로 즉시 reject → stream 종료. 본 fix 후 빈 Vec 로 default →
    // parse 성공 + downstream `for part in parts` 가 0 회 iteration.
    let raw = json!({
        "candidates": [{
            "content": {"role": "model"},
            "index": 0,
        }],
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(1, resp.candidates.len());
    let cand = &resp.candidates[0];
    assert_eq!(Some("model".into()), cand.content.role);
    assert!(cand.content.parts.is_empty(), "parts default to empty Vec");
    assert_eq!(None, cand.finish_reason);
}

#[rstest]
fn response_deserialize_role_only_chunk_full_shape() {
    // FUG-94 — 실제 관찰 가능한 첫 chunk shape (role-only content +
    // responseId + modelVersion 같은 부가 필드 포함) 도 parse 성공
    // 회귀 봉인. "missing field `parts` at line 1 column 45" error 의
    // *line 1 column 45* 가 가리키는 prefix 길이 (45 자 ≒ role-only
    // content prefix) 와 정합.
    let raw = json!({
        "candidates": [{
            "content": {"role": "model"},
            "index": 0,
        }],
        "modelVersion": "gemini-2.5-flash",
        "responseId": "rid_first_chunk",
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(Some("rid_first_chunk".to_string()), resp.response_id);
    assert!(resp.candidates[0].content.parts.is_empty());
}

#[rstest]
fn response_deserialize_silently_ignores_unknown_fields() {
    // arrange — Gemini 가 향후 추가할 필드 (modelVersion, safetyRatings,
    // promptFeedback 등) 가 도착해도 silent ignore.
    let raw = json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "hi"}]},
            "safetyRatings": [{"category": "HARASSMENT", "probability": "NEGLIGIBLE"}],
        }],
        "modelVersion": "gemini-2.5-flash-001",
        "promptFeedback": {"blockReason": null},
    });

    // act
    let resp: GenerateContentResponse =
        serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(1, resp.candidates.len());
}
