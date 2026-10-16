//! Assistant / User / ToolResult 메시지 변환 회귀.
//!
//! 책임:
//! - System 위치 invariant + leading System 누적.
//! - Assistant role 매핑 ("assistant" → "model").
//! - `ReasoningTrace` silent drop.
//! - `ToolCall` → wire `FunctionCall` + args JSON parse.
//! - `ReasoningContext { Gemini }` 의 직전 sibling 매핑 (FUG-110).
//! - `ToolResult` 그룹화 + name 복원 + payload wrap.

use fug_types::{LlmContent, LlmMessage, LlmRequest, ToolCallId, ToolResult};
use rstest::rstest;
use serde_json::json;

use crate::gemini::request::RequestBuildError;
use crate::gemini::request::build;
use crate::gemini::wire::{Content, Part};

use super::build_ok;

// ─── system extraction ──────────────────────────────────────────

#[rstest]
fn leading_system_single_extracts_to_system_instruction() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::System {
        content: "be concise".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — systemInstruction.parts = [Text("be concise")], role 부재.
    let si = built.body.system_instruction.expect("present");
    assert_eq!(None, si.role);
    assert!(matches!(&si.parts[0], Part::Text { text, .. } if text == "be concise"));
    assert_eq!(1, built.body.contents.len());
}

#[rstest]
fn leading_system_multi_join_with_double_newline() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::System {
        content: "p1".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "p2".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert
    let si = built.body.system_instruction.expect("present");
    assert!(matches!(&si.parts[0], Part::Text { text, .. } if text == "p1\n\np2"));
}

#[rstest]
fn system_prompt_and_leading_system_messages_join_in_order() {
    // arrange — system_prompt 가 맨 앞에, leading System 들이 append.
    let mut req = LlmRequest::new("m");
    req.system_prompt = Some("BASE".into());
    req.messages.push(LlmMessage::System {
        content: "extra1".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "extra2".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert
    let si = built.body.system_instruction.expect("present");
    assert!(matches!(&si.parts[0], Part::Text { text, .. } if text == "BASE\n\nextra1\n\nextra2"));
}

#[rstest]
fn system_after_user_returns_error() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "mid".into(),
    });

    // act
    let err = build(req).expect_err("build fails");

    // assert
    assert!(matches!(err, RequestBuildError::SystemMessageNotAtStart));
}

// ─── role mapping (assistant → model) ───────────────────────────

#[rstest]
fn assistant_message_uses_role_model_not_assistant() {
    // arrange — Gemini 는 "model" role 명. anthropic "assistant" 와 차이.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::Text { text: "ok".into() }],
    });

    // act
    let built = build_ok(req);

    // assert
    assert_eq!(Some("model".into()), built.body.contents[0].role);
}

// ─── thinking dropped silently ──────────────────────────────────

#[rstest]
fn assistant_thinking_part_dropped_silently() {
    // arrange — Gemini API 가 thinking part 수신 경로 부재 → drop, warning
    // 부재 (cross-provider 변환의 자연 손실).
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "before".into(),
            },
            LlmContent::ReasoningTrace {
                text: "step".into(),
                signature: Some("sig".into()),
            },
            LlmContent::Text {
                text: "after".into(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — Thinking 은 부재, text 만 보존.
    let content = &built.body.contents[0];
    assert_eq!(2, content.parts.len());
    assert!(matches!(&content.parts[0], Part::Text { text, .. } if text == "before"));
    assert!(matches!(&content.parts[1], Part::Text { text, .. } if text == "after"));
    assert!(built.warnings.is_empty());
}

// ─── ToolCall → FunctionCall ────────────────────────────────────

#[rstest]
fn assistant_tool_call_maps_to_function_call_with_id_and_parsed_args() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("call_1".into()),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }],
    });

    // act
    let built = build_ok(req);

    // assert
    let content = &built.body.contents[0];
    match &content.parts[0] {
        Part::FunctionCall { function_call, .. } => {
            assert_eq!(Some("call_1".to_string()), function_call.id);
            assert_eq!("search", function_call.name);
            assert_eq!(json!({"q": "rust"}), function_call.args);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

#[rstest]
fn assistant_tool_call_arguments_not_json_returns_error_with_tool_name() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("c1".into()),
            name: "broken".into(),
            arguments: "not-json".into(),
        }],
    });

    // act
    let err = build(req).expect_err("build fails");

    // assert
    match err {
        RequestBuildError::AssistantToolArgsNotJson { tool_name, .. } => {
            assert_eq!("broken", tool_name);
        }
        other => panic!("expected AssistantToolArgsNotJson, got {other:?}"),
    }
}

#[rstest]
fn assistant_tool_call_followed_by_gemini_reasoning_context_attaches_signature() {
    // FUG-110 — `LlmContent::ToolCall` 직후 `ReasoningContext { Gemini, sig }`
    // 가 도착하면 peek-ahead 매핑으로 wire functionCall part 의
    // thoughtSignature 필드에 동봉. raw id 그대로 (옛 `\u{1F}` 인코딩 폐기).

    // arrange — ToolCall + ReasoningContext(Gemini, sig) 인접 sequence.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::ToolCall {
                id: ToolCallId("call_3x".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::Gemini,
                opaque_payload: "sig_blob_abc".into(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — wire 에 raw id + sibling thoughtSignature.
    let content = &built.body.contents[0];
    assert_eq!(
        1,
        content.parts.len(),
        "ReasoningContext 가 별도 part 를 안 차지"
    );
    match &content.parts[0] {
        Part::FunctionCall {
            function_call,
            thought_signature,
        } => {
            assert_eq!(Some("call_3x".to_string()), function_call.id);
            assert_eq!(Some("sig_blob_abc".to_string()), *thought_signature);
            assert_eq!("search", function_call.name);
            assert_eq!(json!({"q": "rust"}), function_call.args);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

#[rstest]
fn assistant_tool_call_with_plain_id_omits_thought_signature() {
    // FUG-98 — encoded separator 부재 (gemini-2.5 stream 의 raw id 그대로
    // 흐른 경우 또는 다른 provider 인 경우) thoughtSignature 부재 + raw id
    // 가 전체 string 그대로. 회귀 path 보존.

    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("call_plain".into()),
            name: "search".into(),
            arguments: "{}".into(),
        }],
    });

    // act
    let built = build_ok(req);

    // assert
    let content = &built.body.contents[0];
    match &content.parts[0] {
        Part::FunctionCall {
            function_call,
            thought_signature,
        } => {
            assert_eq!(Some("call_plain".to_string()), function_call.id);
            assert_eq!(None, *thought_signature);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
}

// ─── ToolResult → FunctionResponse ──────────────────────────────

#[rstest]
fn tool_result_with_plain_call_id_maps_to_function_response() {
    // FUG-110 — ToolResult.call_id 가 raw id (옛 `\u{1F}` 인코딩 폐기). wire
    // 의 functionResponse.id 에 raw id 그대로 + name 매칭 정합.

    // arrange — assistant 가 raw id 로 ToolCall, ToolResult 가 같은 raw id 회신.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("call_3x".into()),
            name: "search".into(),
            arguments: "{}".into(),
        }],
    });
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("call_3x".into()),
        details: "ok".into(),
        is_error: false,
    }));

    // act
    let built = build_ok(req);

    // assert — wire functionResponse 에 raw id + name 매칭 보존.
    match &built.body.contents[1].parts[0] {
        Part::FunctionResponse { function_response } => {
            assert_eq!(Some("call_3x".to_string()), function_response.id);
            assert_eq!("search", function_response.name);
        }
        other => panic!("expected FunctionResponse, got {other:?}"),
    }
}

// ─── FUG-110: peek-ahead 매핑 (직전 Text/ToolCall 의 sibling) ───────

/// helper — text content 의 thought_signature 추출. 본 message 의 LlmContent
/// 가 Text 만 보유한다는 전제.
fn extract_text_sigs(content: &Content) -> Vec<Option<String>> {
    content
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Text {
                thought_signature, ..
            } => Some(thought_signature.clone()),
            _ => None,
        })
        .collect()
}

#[rstest]
fn text_followed_by_gemini_reasoning_context_attaches_signature_to_sibling() {
    // FUG-110 — Text 직후 ReasoningContext(Gemini, sig) 가 도착하면 peek-ahead
    // 매핑으로 wire Part::Text 의 thought_signature 필드에 동봉.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text { text: "a".into() },
            LlmContent::Text { text: "b".into() },
            LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::Gemini,
                opaque_payload: "sig".into(),
            },
        ],
    });

    // act
    let built = build(req).expect("build succeeds");

    // assert — Text("b") 의 sibling 으로 sig, "a" 는 sig 부재.
    let sigs = extract_text_sigs(&built.body.contents[1]);
    assert_eq!(vec![None, Some("sig".to_string())], sigs);
}

#[rstest]
fn text_without_following_reasoning_context_omits_signature() {
    // FUG-110 — Text 만 (ReasoningContext 부재) — 모든 wire Part::Text 의
    // thought_signature 모두 None.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text { text: "a".into() },
            LlmContent::Text { text: "b".into() },
        ],
    });

    // act
    let built = build(req).expect("build succeeds");

    // assert
    let sigs = extract_text_sigs(&built.body.contents[1]);
    assert_eq!(vec![None, None], sigs);
}

#[rstest]
fn older_assistant_turn_reasoning_context_does_not_leak_into_latest_turn() {
    // FUG-110 — 각 turn 의 ReasoningContext 는 *그 turn 의 직전 sibling*
    // 만 매핑. 다른 turn 영향 0.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "q1".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "older".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::Gemini,
                opaque_payload: "sig_older".into(),
            },
        ],
    });
    req.messages.push(LlmMessage::User {
        content: "q2".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::Text {
            text: "latest".into(),
        }],
    });

    // act
    let built = build(req).expect("build succeeds");

    // assert — older turn 의 sig 가 그 turn 안 동봉, latest turn 은 sig 부재.
    // contents: [user "q1", model older, user "q2", model latest]
    let older_sigs = extract_text_sigs(&built.body.contents[1]);
    assert_eq!(vec![Some("sig_older".to_string())], older_sigs);
    let latest_sigs = extract_text_sigs(&built.body.contents[3]);
    assert_eq!(vec![None], latest_sigs);
}

#[rstest]
fn standalone_reasoning_context_without_sibling_is_dropped() {
    // FUG-110 — 직전 매핑 없는 ReasoningContext (Assistant content vec 의
    // *첫 element* 가 ReasoningContext) → drop. wire 안 그 sig 가 어디에도
    // 안 나타남.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::Gemini,
                opaque_payload: "orphan_sig".into(),
            },
            LlmContent::Text {
                text: "answer".into(),
            },
        ],
    });

    // act
    let built = build(req).expect("build succeeds");

    // assert — Text("answer") 만, sig 동봉 부재.
    let assistant_content = &built.body.contents[1];
    assert_eq!(1, assistant_content.parts.len());
    let sigs = extract_text_sigs(assistant_content);
    assert_eq!(vec![None], sigs);
}

#[rstest]
fn reasoning_context_with_non_gemini_provider_tag_is_dropped() {
    // FUG-110 — cross-provider model swap 시: 옛 OpenAI ReasoningContext 가
    // Gemini request 에 도달하면 *consume 안 함, drop*. 다음 element (있다면)
    // 는 자연스럽게 처리. provider_tag mismatch 의 inline 검출.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "answer".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::OpenAI,
                opaque_payload: "foreign_sig".into(),
            },
        ],
    });

    // act
    let built = build(req).expect("build succeeds");

    // assert — Text("answer") 의 sibling 은 None (mismatch 의 ReasoningContext drop).
    let assistant_content = &built.body.contents[1];
    let sigs = extract_text_sigs(assistant_content);
    assert_eq!(vec![None], sigs);
}

#[rstest]
fn consecutive_tool_results_group_into_single_user_content() {
    // arrange — assistant 가 3 tool_call, 그 응답 3 ToolResult.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "do it".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::ToolCall {
                id: ToolCallId("c1".into()),
                name: "f1".into(),
                arguments: "{}".into(),
            },
            LlmContent::ToolCall {
                id: ToolCallId("c2".into()),
                name: "f2".into(),
                arguments: "{}".into(),
            },
        ],
    });
    for i in 1..=2 {
        req.messages.push(LlmMessage::ToolResult(ToolResult {
            call_id: ToolCallId(format!("c{i}")),
            details: format!("r{i}"),
            is_error: false,
        }));
    }

    // act
    let built = build_ok(req);

    // assert — contents 3개 (user / model / user-grouped).
    assert_eq!(3, built.body.contents.len());
    let grouped = &built.body.contents[2];
    assert_eq!(Some("user".into()), grouped.role);
    assert_eq!(2, grouped.parts.len());
    for (i, part) in grouped.parts.iter().enumerate() {
        match part {
            Part::FunctionResponse { function_response } => {
                assert_eq!(Some(format!("c{}", i + 1)), function_response.id);
                assert_eq!(format!("f{}", i + 1), function_response.name);
                assert_eq!(
                    json!({"output": format!("r{}", i + 1)}),
                    function_response.response
                );
            }
            other => panic!("expected FunctionResponse, got {other:?}"),
        }
    }
}

#[rstest]
fn tool_result_name_falls_back_to_empty_when_no_preceding_call() {
    // arrange — ToolResult 만 단독 (caller bug 이지만 hard fail 안 함).
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("orphan".into()),
        details: "x".into(),
        is_error: false,
    }));

    // act
    let built = build_ok(req);

    // assert — name 은 "" (Gemini 가 runtime reject 하겠지만 그 시점에
    // 책임 전이).
    match &built.body.contents[0].parts[0] {
        Part::FunctionResponse { function_response } => {
            assert_eq!("", function_response.name);
            assert_eq!(Some("orphan".into()), function_response.id);
        }
        other => panic!("expected FunctionResponse, got {other:?}"),
    }
}

#[rstest]
fn tool_result_is_error_wraps_with_error_key() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("c1".into()),
            name: "f".into(),
            arguments: "{}".into(),
        }],
    });
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("c1".into()),
        details: "boom".into(),
        is_error: true,
    }));

    // act
    let built = build_ok(req);

    // assert — response = {"error": "boom"} (string fallback, parse 실패).
    match &built.body.contents[1].parts[0] {
        Part::FunctionResponse { function_response } => {
            assert_eq!(json!({"error": "boom"}), function_response.response);
        }
        other => panic!("expected FunctionResponse, got {other:?}"),
    }
}

#[rstest]
fn tool_result_valid_json_details_unwrapped_into_payload() {
    // arrange — details 가 valid JSON object 면 그대로 wrap (string
    // double-encoding 회피).
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("c1".into()),
            name: "f".into(),
            arguments: "{}".into(),
        }],
    });
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("c1".into()),
        details: r#"{"ok":true,"n":42}"#.into(),
        is_error: false,
    }));

    // act
    let built = build_ok(req);

    // assert
    match &built.body.contents[1].parts[0] {
        Part::FunctionResponse { function_response } => {
            assert_eq!(
                json!({"output": {"ok": true, "n": 42}}),
                function_response.response,
            );
        }
        other => panic!("expected FunctionResponse, got {other:?}"),
    }
}

// ─── FUG-105 — UserMultimodal silent drop ──────────────────────────

#[rstest]
fn fug105_user_multimodal_drops_without_emitting_wire_content() {
    // arrange — UserMultimodal { OpenAI, .. } 가 Gemini build 에 도달.
    // text-only User 가 함께 있으면 정상 변환 보존.
    use fug_types::ProviderId;
    let mut req = LlmRequest::new("gemini-2.5-flash");
    req.messages.push(LlmMessage::User {
        content: "first".into(),
    });
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: r#"[{"type":"input_text","text":"x"}]"#.into(),
    });
    req.messages.push(LlmMessage::User {
        content: "second".into(),
    });

    // act
    let built = build_ok(req);

    // assert — wire Content 2개 (text-only 만). UserMultimodal drop.
    let contents = &built.body.contents;
    assert_eq!(2, contents.len());
    assert_eq!(Some("user".to_string()), contents[0].role);
    match &contents[0].parts[0] {
        Part::Text { text, .. } => assert_eq!("first", text),
        other => panic!("expected Text, got {other:?}"),
    }
    match &contents[1].parts[0] {
        Part::Text { text, .. } => assert_eq!("second", text),
        other => panic!("expected Text, got {other:?}"),
    }
}
