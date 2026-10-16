//! Assistant content 변환 회귀 — Text/ToolCall/Thinking interleaving,
//! ToolCall arguments JSON parse 실패 시 `AssistantToolArgsNotJson`.

use fug_types::{LlmContent, LlmMessage, LlmRequest, ToolCallId};
use rstest::rstest;
use serde_json::json;

use super::build_ok;
use crate::anthropic::request::{build, RequestBuildError};
use crate::anthropic::wire::{AssistantContentBlock, RequestMessage};

// ─── Q6: Assistant mixed blocks ─────────────────────────────────

#[rstest]
fn q6_assistant_mixed_blocks_map_to_assistant_content_blocks() {
    // arrange — Text + ToolCall + Thinking interleaving.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::Text {
                text: "answer".into(),
            },
            LlmContent::ToolCall {
                id: ToolCallId("toolu_1".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            },
            LlmContent::ReasoningTrace {
                text: "step".into(),
                signature: Some("sig".into()),
            },
        ],
    });

    // act
    let body = build_ok(req);

    // assert
    match &body.messages[0] {
        RequestMessage::Assistant { content } => {
            assert_eq!(3, content.len());
            assert!(matches!(&content[0], AssistantContentBlock::Text { text } if text == "answer"));
            match &content[1] {
                AssistantContentBlock::ToolUse { id, name, input } => {
                    assert_eq!("toolu_1", id);
                    assert_eq!("search", name);
                    assert_eq!(&json!({"q": "rust"}), input);
                }
                other => panic!("expected ToolUse, got {other:?}"),
            }
            assert!(matches!(
                &content[2],
                AssistantContentBlock::Thinking { thinking, signature: Some(s) }
                    if thinking == "step" && s == "sig"
            ));
        }
        other => panic!("expected Assistant, got {other:?}"),
    }
}

#[rstest]
fn q6b_assistant_tool_call_arguments_not_json_returns_error() {
    // arrange — arguments 가 invalid JSON.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("toolu_x".into()),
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
