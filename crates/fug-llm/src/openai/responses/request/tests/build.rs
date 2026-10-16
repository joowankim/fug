//! `build()` 의 *base 변환 path* — system / user / assistant text-only 가
//! `InputItem` array 의 올바른 위치 + 모양으로 변환되는지의 회귀.

use fug_types::{LlmContent, LlmMessage, LlmRequest, ProviderId};
use rstest::rstest;

use crate::openai::responses::request::{RequestBuildError, build};
use crate::openai::responses::wire::{ContentPart, InputItem, MessageContent};

use super::build_ok;

#[rstest]
fn assistant_text_and_user_messages_convert_to_input_array() {
    // arrange — user + assistant text + user 2 turn 으로 LlmRequest.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "first".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::Text {
            text: "answer".into(),
        }],
    });
    req.messages.push(LlmMessage::User {
        content: "second".into(),
    });

    // act
    let built = build_ok(req);

    // assert — input array 가 message 3 entry 로 변환.
    let input = &built.body.input;
    assert_eq!(3, input.len());
    match &input[0] {
        InputItem::Message { role, content } => {
            assert_eq!("user", role);
            assert!(matches!(content, MessageContent::Text(t) if t == "first"));
        }
        other => panic!("expected Message(user), got {other:?}"),
    }
    match &input[1] {
        InputItem::Message { role, content } => {
            assert_eq!("assistant", role);
            match content {
                MessageContent::Parts(parts) => {
                    assert_eq!(1, parts.len());
                    assert!(
                        matches!(&parts[0], ContentPart::OutputText { text } if text == "answer")
                    );
                }
                other => panic!("expected Parts, got {other:?}"),
            }
        }
        other => panic!("expected Message(assistant), got {other:?}"),
    }
    match &input[2] {
        InputItem::Message { role, .. } => assert_eq!("user", role),
        other => panic!("expected Message(user), got {other:?}"),
    }
}

#[rstest]
fn system_prompt_field_prepends_system_message_to_input() {
    // arrange — `LlmRequest.system_prompt` (별 field) 가 input 의 첫
    // entry 인 system message 로 변환되는 path. messages 안 user 1개.
    let mut req = LlmRequest::new("o4-mini");
    req.system_prompt = Some("You are helpful.".into());
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — input[0] 은 system message, input[1] 은 user message.
    let input = &built.body.input;
    assert_eq!(2, input.len());
    match &input[0] {
        InputItem::Message { role, content } => {
            assert_eq!("system", role);
            match content {
                MessageContent::Text(t) => assert_eq!("You are helpful.", t),
                other => panic!("expected Text content, got: {other:?}"),
            }
        }
        other => panic!("expected system Message, got: {other:?}"),
    }
    match &input[1] {
        InputItem::Message { role, .. } => assert_eq!("user", role),
        other => panic!("expected user Message, got: {other:?}"),
    }
}

#[rstest]
fn system_message_in_messages_list_converts_to_input_with_system_role() {
    // arrange — `LlmMessage::System` variant (messages list 에 등장) 의
    // 변환 path. system_prompt field 는 비어 있고 messages 에 System +
    // User 2개.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::System {
        content: "system rule".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });

    // act
    let built = build_ok(req);

    // assert — input[0] 은 system message (role=system), input[1] 은 user.
    let input = &built.body.input;
    assert_eq!(2, input.len());
    match &input[0] {
        InputItem::Message { role, content } => {
            assert_eq!("system", role);
            match content {
                MessageContent::Text(t) => assert_eq!("system rule", t),
                other => panic!("expected Text content, got: {other:?}"),
            }
        }
        other => panic!("expected system Message, got: {other:?}"),
    }
    match &input[1] {
        InputItem::Message { role, .. } => assert_eq!("user", role),
        other => panic!("expected user Message, got: {other:?}"),
    }
}

// ─── FUG-105 — UserMultimodal opaque_payload 변환 path ──────────────

/// 단일 user multimodal message + 한 `Parts` content 의 *기대 모양* 단위 assert.
fn assert_user_parts(item: &InputItem, expected_parts: &[ContentPart]) {
    match item {
        InputItem::Message { role, content } => {
            assert_eq!("user", role);
            match content {
                MessageContent::Parts(parts) => {
                    assert_eq!(expected_parts, parts.as_slice());
                }
                other => panic!("expected Parts content, got {other:?}"),
            }
        }
        other => panic!("expected Message(user), got {other:?}"),
    }
}

#[rstest]
fn user_multimodal_openai_text_and_image_converts_to_parts() {
    // arrange — FUG-105 핵심 path. opaque_payload 가 input_text + input_image
    // mixed → Parts([InputText, InputImage]) 으로 변환.
    let payload = serde_json::json!([
        {"type": "input_text", "text": "what is this?"},
        {"type": "input_image", "image_url": "data:image/png;base64,iVBOR"},
    ])
    .to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let built = build_ok(req);

    // assert
    let input = &built.body.input;
    assert_eq!(1, input.len());
    assert_user_parts(
        &input[0],
        &[
            ContentPart::InputText {
                text: "what is this?".into(),
            },
            ContentPart::InputImage {
                image_url: "data:image/png;base64,iVBOR".into(),
                detail: None,
            },
        ],
    );
    // warnings 부재 — 자기 provider_tag 정합.
    assert!(built.warnings.is_empty());
}

#[rstest]
fn user_multimodal_openai_file_id_only_converts_to_input_file() {
    // arrange — file_id reference 만 (file_data / filename 부재).
    let payload = serde_json::json!([
        {"type": "input_file", "file_id": "file-abc123"},
    ])
    .to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let built = build_ok(req);

    // assert
    assert_user_parts(
        &built.body.input[0],
        &[ContentPart::InputFile {
            file_id: Some("file-abc123".into()),
            file_data: None,
            filename: None,
        }],
    );
}

#[rstest]
fn user_multimodal_openai_file_data_and_filename_converts_to_input_file() {
    // arrange — inline base64 + filename.
    let payload = serde_json::json!([
        {"type": "input_file", "file_data": "JVBERi0xLjQK", "filename": "doc.pdf"},
    ])
    .to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let built = build_ok(req);

    // assert
    assert_user_parts(
        &built.body.input[0],
        &[ContentPart::InputFile {
            file_id: None,
            file_data: Some("JVBERi0xLjQK".into()),
            filename: Some("doc.pdf".into()),
        }],
    );
}

#[rstest]
fn user_multimodal_provider_tag_mismatch_drops_with_warning() {
    // arrange — provider_tag = Gemini 가 OpenAI request build 에 도달 → drop.
    // text-only User 가 함께 있으면 정상 변환 보존.
    let payload = serde_json::json!([{"type": "input_text", "text": "x"}]).to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "first".into(),
    });
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::Gemini,
        opaque_payload: payload,
    });
    req.messages.push(LlmMessage::User {
        content: "second".into(),
    });

    // act
    let built = build_ok(req);

    // assert — input 2 entry (multimodal drop), warnings 1 entry.
    let input = &built.body.input;
    assert_eq!(2, input.len());
    match &input[0] {
        InputItem::Message { content, .. } => {
            assert!(matches!(content, MessageContent::Text(t) if t == "first"));
        }
        other => panic!("expected Message, got {other:?}"),
    }
    match &input[1] {
        InputItem::Message { content, .. } => {
            assert!(matches!(content, MessageContent::Text(t) if t == "second"));
        }
        other => panic!("expected Message, got {other:?}"),
    }
    assert_eq!(1, built.warnings.len());
    assert!(
        built.warnings[0].contains("user multimodal from Gemini"),
        "warning: {}",
        built.warnings[0]
    );
}

#[rstest]
fn user_multimodal_openai_invalid_json_returns_payload_error() {
    // arrange — opaque_payload 가 JSON 아님 → hard error.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: "not json {{{".into(),
    });

    // act
    let err = build(req).expect_err("expected UserMultimodalPayloadNotJson");

    // assert
    assert!(
        matches!(err, RequestBuildError::UserMultimodalPayloadNotJson { .. }),
        "got {err:?}",
    );
}

#[rstest]
fn user_multimodal_openai_unknown_variant_returns_payload_error() {
    // arrange — JSON parse 는 가능하지만 ContentPart variant 부재.
    let payload = serde_json::json!([{"type": "unknown_kind", "blah": "blah"}]).to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let err = build(req).expect_err("expected UserMultimodalPayloadNotJson");

    // assert
    assert!(
        matches!(err, RequestBuildError::UserMultimodalPayloadNotJson { .. }),
        "got {err:?}",
    );
}

#[rstest]
fn user_multimodal_image_with_detail_propagates() {
    // arrange — image_url + detail "high" 가 wire variant 에 보존.
    let payload = serde_json::json!([
        {"type": "input_image", "image_url": "https://example.com/x.png", "detail": "high"},
    ])
    .to_string();
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let built = build_ok(req);

    // assert
    assert_user_parts(
        &built.body.input[0],
        &[ContentPart::InputImage {
            image_url: "https://example.com/x.png".into(),
            detail: Some("high".into()),
        }],
    );
}

#[rstest]
fn user_text_only_regression_unchanged_by_user_multimodal_addition() {
    // arrange — Q-12 회귀 — FUG-102 의 text-only path 가 그대로 동작.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — Text(hi) 단일 entry. warnings 부재.
    assert_eq!(1, built.body.input.len());
    match &built.body.input[0] {
        InputItem::Message { role, content } => {
            assert_eq!("user", role);
            assert!(matches!(content, MessageContent::Text(t) if t == "hi"));
        }
        other => panic!("expected Message, got {other:?}"),
    }
    assert!(built.warnings.is_empty());
}
