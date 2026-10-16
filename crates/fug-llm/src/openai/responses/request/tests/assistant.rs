//! Assistant 안 *복잡한 변환* 회귀 — text + ToolCall + ReasoningTrace +
//! ReasoningContext 의 interleave + 직전 위치 reasoning push + cross-provider
//! drop + 잘못된 payload silent drop. FUG-111 / FUG-113 / FUG-114 가 박은 핵심
//! path.

use fug_types::{LlmContent, LlmMessage, LlmRequest, ProviderId};
use rstest::rstest;
use serde_json::json;

use crate::openai::responses::wire::{ContentPart, InputItem, MessageContent};

use super::build_ok;

#[rstest]
fn reasoning_context_in_assistant_inserts_reasoning_input_item_after_message() {
    // FUG-111 — transcript 의 Assistant 안에 `LlmContent::ReasoningContext
    // { OpenAI, opaque_payload }` 가 박혀 도착하면 *그 Assistant Message
    // 직후* 에 `InputItem::Reasoning { id, summary: [], encrypted_content }`
    // 으로 재구성. 옛 *마지막 user 직전* 위치와 정합 (Assistant 가 마지막
    // user 의 직전이므로 위치 동일).
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "first".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "thought".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: json!({
                    "id": "rs_xyz",
                    "encrypted_content": "opaque_blob"
                })
                .to_string(),
            },
        ],
    });
    req.messages.push(LlmMessage::User {
        content: "follow up".into(),
    });

    // act
    let built = build_ok(req);

    // assert — input array: [user "first", assistant "thought",
    // reasoning "rs_xyz", user "follow up"].
    let input = &built.body.input;
    assert_eq!(4, input.len());
    match &input[2] {
        InputItem::Reasoning {
            id,
            summary,
            encrypted_content,
        } => {
            assert_eq!("rs_xyz", id);
            assert!(summary.is_empty(), "summary 는 빈 vec — Trace 가 별 stream event 로 분리");
            assert_eq!(Some("opaque_blob".to_string()), *encrypted_content);
        }
        other => panic!("expected Reasoning, got {other:?}"),
    }
    match &input[3] {
        InputItem::Message { role, content } => {
            assert_eq!("user", role);
            assert!(matches!(content, MessageContent::Text(t) if t == "follow up"));
        }
        other => panic!("expected Message(user), got {other:?}"),
    }
}

#[rstest]
fn reasoning_context_with_non_openai_provider_tag_is_dropped() {
    // FUG-111 — cross-provider swap 상황: 옛 Gemini ReasoningContext 가
    // OpenAI request 에 도달 시 silent drop. F-5 의 공통 utility 흡수
    // 전까지 inline 검출.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "answer".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Gemini,
                opaque_payload: "foreign_sig".into(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — input array 안 InputItem::Reasoning 부재 (mismatch drop).
    let input = &built.body.input;
    assert!(
        !input
            .iter()
            .any(|i| matches!(i, InputItem::Reasoning { .. })),
        "Gemini ReasoningContext 가 OpenAI request 에 도달 시 drop",
    );
}

#[rstest]
fn reasoning_context_with_invalid_json_payload_is_dropped() {
    // FUG-111 — opaque_payload JSON 디코드 실패 시 silent drop (transcript
    // 손상에 hard error 부적합).
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "answer".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: "not a json".into(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — input array 안 InputItem::Reasoning 부재.
    let input = &built.body.input;
    assert!(
        !input
            .iter()
            .any(|i| matches!(i, InputItem::Reasoning { .. })),
        "JSON 디코드 실패 시 drop",
    );
}

#[rstest]
fn thinking_content_is_dropped_silently() {
    // FUG-102 — LlmContent::ReasoningTrace (Anthropic 패턴) 은 OpenAI 의
    // reasoning items 와 의미 다름. silent drop, input 에 출현 부재.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::ReasoningTrace {
                text: "internal".into(),
                signature: Some("sig".into()),
            },
            LlmContent::Text {
                text: "visible".into(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — assistant message 안 thinking 은 drop, text 만.
    let input = &built.body.input;
    assert_eq!(2, input.len());
    match &input[1] {
        InputItem::Message { role, content } => {
            assert_eq!("assistant", role);
            match content {
                MessageContent::Parts(parts) => {
                    assert_eq!(1, parts.len());
                    assert!(matches!(&parts[0], ContentPart::OutputText { text } if text == "visible"));
                }
                other => panic!("expected Parts, got {other:?}"),
            }
        }
        other => panic!("expected Message(assistant), got {other:?}"),
    }
}

#[rstest]
fn reasoning_context_after_assistant_text_with_no_following_user_inserts_reasoning_at_end() {
    // FUG-111 — 마지막 user message 가 부재 (messages 에 Assistant 만).
    // Assistant 안 `LlmContent::ReasoningContext` 가 박혀 있으면 input 의
    // *Assistant Message 직후* 에 InputItem::Reasoning 동봉. 옛 *user
    // 부재 시 input 시작* 정책과 다름 — 새 path 에서는 *Assistant 안
    // 위치* 가 source of truth.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "answer".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: json!({
                    "id": "rs_first",
                    "encrypted_content": "ENC"
                })
                .to_string(),
            },
        ],
    });

    // act
    let built = build_ok(req);

    // assert — input[0] = assistant Message, input[1] = Reasoning(rs_first).
    let input = &built.body.input;
    assert_eq!(2, input.len());
    match &input[0] {
        InputItem::Message { role, .. } => assert_eq!("assistant", role),
        other => panic!("expected assistant Message, got: {other:?}"),
    }
    match &input[1] {
        InputItem::Reasoning {
            id,
            encrypted_content,
            ..
        } => {
            assert_eq!("rs_first", id);
            assert_eq!(&Some("ENC".to_string()), encrypted_content);
        }
        other => panic!("expected Reasoning, got: {other:?}"),
    }
}
