//! Request body 직렬화 회귀 — `MessageRequestBody` 와 sub-type 의
//! `skip_serializing_if` / `tag` / `untagged` 동작 검증. `AssistantContent
//! Block` 의 serialize/deserialize round-trip 도 본 sub-module 책임 (송신
//! body 의 일부이므로).

use rstest::rstest;
use serde_json::json;

use crate::anthropic::wire::{
    AssistantContentBlock, MessageRequestBody, RequestMessage, ThinkingConfig, ToolSchema,
    UserContent, UserContentBlock,
};

// ─── Request body serialize ─────────────────────────────────────

#[rstest]
fn request_body_serialize_minimal_user_only() {
    // arrange — model + 1 user message, 나머지 default.
    let body = MessageRequestBody {
        model: "claude-opus-4-7".into(),
        system: None,
        messages: vec![RequestMessage::User {
            content: UserContent::Text("hi".into()),
        }],
        tools: Vec::new(),
        thinking: None,
        max_tokens: None,
        temperature: None,
        stop_sequences: Vec::new(),
        stream: true,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — system / tools / thinking / max_tokens / temperature /
    // stop_sequences 모두 *필드 부재* (skip_serializing_if 동작).
    assert_eq!(
        json!({
            "model": "claude-opus-4-7",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": true,
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_with_system_and_thinking() {
    // arrange
    let body = MessageRequestBody {
        model: "claude-opus-4-7".into(),
        system: Some("You are concise.".into()),
        messages: vec![RequestMessage::User {
            content: UserContent::Text("hi".into()),
        }],
        tools: Vec::new(),
        thinking: Some(ThinkingConfig::Enabled { budget_tokens: 4096 }),
        max_tokens: Some(2048),
        // f32 → JSON 변환은 정밀도 손실 가능 — fixture 는 *exactly
        // representable* 값 (0.5 = 2^-1) 사용해 round-trip 정합.
        temperature: Some(0.5),
        stop_sequences: Vec::new(),
        stream: true,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert
    assert_eq!(
        json!({
            "model": "claude-opus-4-7",
            "system": "You are concise.",
            "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "enabled", "budget_tokens": 4096},
            "max_tokens": 2048,
            "temperature": 0.5,
            "stream": true,
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_assistant_message_with_mixed_blocks() {
    // arrange — assistant content = [Text, ToolUse, Thinking].
    let body = MessageRequestBody {
        model: "m".into(),
        system: None,
        messages: vec![RequestMessage::Assistant {
            content: vec![
                AssistantContentBlock::Text { text: "answer".into() },
                AssistantContentBlock::ToolUse {
                    id: "toolu_01".into(),
                    name: "search".into(),
                    input: json!({"q": "rust"}),
                },
                AssistantContentBlock::Thinking {
                    thinking: "...".into(),
                    signature: Some("sig".into()),
                },
            ],
        }],
        tools: Vec::new(),
        thinking: None,
        max_tokens: None,
        temperature: None,
        stop_sequences: Vec::new(),
        stream: true,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — type discriminator + 필드 정합.
    assert_eq!(
        json!({
            "model": "m",
            "messages": [{
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "answer"},
                    {"type": "tool_use", "id": "toolu_01", "name": "search", "input": {"q": "rust"}},
                    {"type": "thinking", "thinking": "...", "signature": "sig"},
                ],
            }],
            "stream": true,
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_user_blocks_with_tool_result_group() {
    // arrange — user message 의 content 가 [text, tool_result × 2].
    let body = MessageRequestBody {
        model: "m".into(),
        system: None,
        messages: vec![RequestMessage::User {
            content: UserContent::Blocks(vec![
                UserContentBlock::ToolResult {
                    tool_use_id: "toolu_1".into(),
                    content: r#"{"ok":true}"#.into(),
                    is_error: false,
                },
                UserContentBlock::ToolResult {
                    tool_use_id: "toolu_2".into(),
                    content: "error msg".into(),
                    is_error: true,
                },
            ]),
        }],
        tools: Vec::new(),
        thinking: None,
        max_tokens: None,
        temperature: None,
        stop_sequences: Vec::new(),
        stream: true,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — is_error=false 는 *필드 부재* (skip_serializing_if), true 는 출력.
    assert_eq!(
        json!({
            "model": "m",
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "{\"ok\":true}"},
                    {"type": "tool_result", "tool_use_id": "toolu_2", "content": "error msg", "is_error": true},
                ],
            }],
            "stream": true,
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_with_tools_and_stop_sequences() {
    // arrange
    let body = MessageRequestBody {
        model: "m".into(),
        system: None,
        messages: vec![RequestMessage::User {
            content: UserContent::Text("hi".into()),
        }],
        tools: vec![ToolSchema {
            name: "search".into(),
            description: "Web search".into(),
            input_schema: json!({"type": "object"}),
        }],
        thinking: None,
        max_tokens: None,
        temperature: None,
        stop_sequences: vec!["END".into()],
        stream: true,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert
    assert_eq!(
        json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"name": "search", "description": "Web search", "input_schema": {"type": "object"}}],
            "stop_sequences": ["END"],
            "stream": true,
        }),
        value,
    );
}

// ─── Assistant content block round-trip ─────────────────────────

#[rstest]
fn assistant_content_block_thinking_round_trip_preserves_signature() {
    // arrange
    let original = AssistantContentBlock::Thinking {
        thinking: "step1 step2".into(),
        signature: Some("sig".into()),
    };

    // act
    let value = serde_json::to_value(&original).expect("serialize");
    let actual: AssistantContentBlock = serde_json::from_value(value).expect("deserialize");

    // assert
    assert_eq!(original, actual);
}

#[rstest]
fn assistant_content_block_thinking_round_trip_without_signature() {
    // arrange — signature None → 필드 부재 (skip_serializing_if).
    let original = AssistantContentBlock::Thinking {
        thinking: "body".into(),
        signature: None,
    };

    // act
    let value = serde_json::to_value(&original).expect("serialize");
    let actual: AssistantContentBlock = serde_json::from_value(value.clone()).expect("deserialize");

    // assert — round-trip equality + serialize 시 signature 필드 부재.
    assert_eq!(original, actual);
    assert!(value.get("signature").is_none());
}
