//! SSE streaming event deserialize 회귀 — `MessageEvent` 의 internally
//! tagged 분기 및 sub-payload 의 default/Option 동작 검증.

use rstest::rstest;
use serde_json::json;

use crate::anthropic::wire::{AssistantContentBlock, ContentBlockDelta, MessageEvent};

#[rstest]
fn message_event_deserialize_message_start() {
    // arrange — Anthropic doc 의 message_start 예시 (content 빈 배열로 진입).
    let raw = json!({
        "type": "message_start",
        "message": {
            "id": "msg_01ABCD",
            "type": "message",
            "role": "assistant",
            "content": [],
            "model": "claude-opus-4-7",
            "stop_reason": null,
            "stop_sequence": null,
            "usage": {"input_tokens": 25, "output_tokens": 1},
        },
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::MessageStart { message } => {
            assert_eq!("msg_01ABCD", message.id);
            assert_eq!("assistant", message.role);
            assert_eq!("claude-opus-4-7", message.model);
            assert!(message.content.is_empty());
            assert_eq!(None, message.stop_reason);
            assert_eq!(25, message.usage.input_tokens);
            assert_eq!(1, message.usage.output_tokens);
        }
        other => panic!("expected MessageStart, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_start_text() {
    // arrange
    let raw = json!({
        "type": "content_block_start",
        "index": 0,
        "content_block": {"type": "text", "text": ""},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockStart { index, content_block } => {
            assert_eq!(0, index);
            assert!(matches!(content_block, AssistantContentBlock::Text { ref text } if text.is_empty()));
        }
        other => panic!("expected ContentBlockStart, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_start_tool_use() {
    // arrange — tool_use block 진입.
    let raw = json!({
        "type": "content_block_start",
        "index": 1,
        "content_block": {
            "type": "tool_use",
            "id": "toolu_01XYZ",
            "name": "search",
            "input": {},
        },
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockStart { index, content_block } => {
            assert_eq!(1, index);
            match content_block {
                AssistantContentBlock::ToolUse { id, name, input } => {
                    assert_eq!("toolu_01XYZ", id);
                    assert_eq!("search", name);
                    assert_eq!(json!({}), input);
                }
                other => panic!("expected ToolUse, got {other:?}"),
            }
        }
        other => panic!("expected ContentBlockStart, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_start_thinking() {
    // arrange
    let raw = json!({
        "type": "content_block_start",
        "index": 0,
        "content_block": {"type": "thinking", "thinking": ""},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockStart { content_block, .. } => {
            assert!(matches!(
                content_block,
                AssistantContentBlock::Thinking { ref thinking, signature: None } if thinking.is_empty()
            ));
        }
        other => panic!("expected ContentBlockStart, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_delta_text() {
    // arrange
    let raw = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": {"type": "text_delta", "text": "Hello"},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockDelta { delta, .. } => {
            assert!(matches!(delta, ContentBlockDelta::TextDelta { ref text } if text == "Hello"));
        }
        other => panic!("expected ContentBlockDelta, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_delta_input_json() {
    // arrange
    let raw = json!({
        "type": "content_block_delta",
        "index": 1,
        "delta": {"type": "input_json_delta", "partial_json": "{\"q\":"},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockDelta { index, delta } => {
            assert_eq!(1, index);
            assert!(matches!(
                delta,
                ContentBlockDelta::InputJsonDelta { ref partial_json } if partial_json == r#"{"q":"#
            ));
        }
        other => panic!("expected ContentBlockDelta, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_delta_thinking() {
    // arrange
    let raw = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": {"type": "thinking_delta", "thinking": "considering"},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockDelta { delta, .. } => {
            assert!(matches!(
                delta,
                ContentBlockDelta::ThinkingDelta { ref thinking } if thinking == "considering"
            ));
        }
        other => panic!("expected ContentBlockDelta, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_delta_signature() {
    // arrange
    let raw = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": {"type": "signature_delta", "signature": "abc123"},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::ContentBlockDelta { delta, .. } => {
            assert!(matches!(
                delta,
                ContentBlockDelta::SignatureDelta { ref signature } if signature == "abc123"
            ));
        }
        other => panic!("expected ContentBlockDelta, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_content_block_stop() {
    // arrange
    let raw = json!({"type": "content_block_stop", "index": 0});

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert!(matches!(event, MessageEvent::ContentBlockStop { index: 0 }));
}

#[rstest]
fn message_event_deserialize_message_delta_with_stop_reason_and_usage() {
    // arrange
    let raw = json!({
        "type": "message_delta",
        "delta": {"stop_reason": "end_turn", "stop_sequence": null},
        "usage": {"output_tokens": 42},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::MessageDelta { delta, usage } => {
            assert_eq!(Some("end_turn".to_string()), delta.stop_reason);
            assert_eq!(None, delta.stop_sequence);
            assert_eq!(42, usage.output_tokens);
        }
        other => panic!("expected MessageDelta, got {other:?}"),
    }
}

#[rstest]
fn message_event_deserialize_message_stop() {
    // arrange
    let raw = json!({"type": "message_stop"});

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert!(matches!(event, MessageEvent::MessageStop));
}

#[rstest]
fn message_event_deserialize_ping() {
    // arrange
    let raw = json!({"type": "ping"});

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert!(matches!(event, MessageEvent::Ping));
}

#[rstest]
fn message_event_deserialize_error_event() {
    // arrange — mid-stream error event.
    let raw = json!({
        "type": "error",
        "error": {"type": "overloaded_error", "message": "Overloaded"},
    });

    // act
    let event: MessageEvent = serde_json::from_value(raw).expect("deserialize");

    // assert
    match event {
        MessageEvent::Error { error } => {
            assert_eq!("overloaded_error", error.error_type);
            assert_eq!("Overloaded", error.message);
        }
        other => panic!("expected Error, got {other:?}"),
    }
}
