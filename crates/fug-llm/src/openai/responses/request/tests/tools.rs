//! ToolCall / ToolResult round-trip + ToolSchema 변환 + error path 회귀.

use fug_types::{LlmContent, LlmMessage, LlmRequest, ToolCallId, ToolResult};
use rstest::rstest;
use serde_json::json;

use crate::openai::responses::request::{RequestBuildError, build};
use crate::openai::responses::wire::{InputItem, Tool};

use super::build_ok;

#[rstest]
fn tool_call_and_tool_result_round_trip_via_call_id() {
    // arrange — Assistant tool_call + ToolResult.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "search".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("call_abc".into()),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }],
    });
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("call_abc".into()),
        details: "found".into(),
        is_error: false,
    }));

    // act
    let built = build_ok(req);

    // assert — 3 entries: user message + function_call + function_call_output.
    let input = &built.body.input;
    assert_eq!(3, input.len());
    match &input[1] {
        InputItem::FunctionCall {
            call_id,
            name,
            arguments,
            ..
        } => {
            assert_eq!("call_abc", call_id);
            assert_eq!("search", name);
            assert_eq!(r#"{"q":"rust"}"#, arguments);
        }
        other => panic!("expected FunctionCall, got {other:?}"),
    }
    match &input[2] {
        InputItem::FunctionCallOutput { call_id, output } => {
            assert_eq!("call_abc", call_id);
            assert_eq!("found", output);
        }
        other => panic!("expected FunctionCallOutput, got {other:?}"),
    }
}

#[rstest]
fn tools_convert_to_wire_function_tool_with_parsed_parameters() {
    // arrange — ToolSchema → wire Tool::Function.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.tools.push(fug_types::ToolSchema {
        name: "search".into(),
        description: "Web search".into(),
        input_schema: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
    });

    // act
    let built = build_ok(req);

    // assert
    assert_eq!(1, built.body.tools.len());
    match &built.body.tools[0] {
        Tool::Function {
            name,
            description,
            parameters,
            strict,
        } => {
            assert_eq!("search", name);
            assert_eq!("Web search", description);
            assert_eq!(
                json!({"type":"object","properties":{"q":{"type":"string"}}}),
                *parameters,
            );
            assert_eq!(None, *strict);
        }
    }
}

#[rstest]
fn tool_schema_with_invalid_json_returns_request_build_error_with_tool_name() {
    // arrange — input_schema 가 깨진 JSON. build_tools 가 ToolSchemaNotJson
    // 으로 Err 반환. error 의 Display impl (#[error("tool schema not JSON
    // for tool {tool_name}: {source}")]) 에 진입.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.tools.push(fug_types::ToolSchema {
        name: "broken_tool".into(),
        description: "broken".into(),
        input_schema: "not-json".into(),
    });

    // act
    let err = build(req).expect_err("build should fail");

    // assert — error message 에 tool_name 포함 + Display impl 호출.
    let msg = format!("{err}");
    assert!(msg.contains("tool schema not JSON"));
    assert!(msg.contains("broken_tool"));
    match err {
        RequestBuildError::ToolSchemaNotJson { tool_name, .. } => {
            assert_eq!("broken_tool", tool_name);
        }
        other => panic!("expected ToolSchemaNotJson, got {other:?}"),
    }
}
