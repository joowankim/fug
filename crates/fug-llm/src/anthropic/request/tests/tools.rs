//! Tool schema 변환 회귀 — `input_schema` JSON parse 성공/실패.

use fug_types::LlmRequest;
use rstest::rstest;
use serde_json::json;

use super::build_ok;
use crate::anthropic::request::{build, RequestBuildError};

// ─── Q9/Q10: tools schema ───────────────────────────────────────

#[rstest]
fn q9_tools_schema_string_parsed_into_value_and_embedded() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.tools.push(fug_types::ToolSchema {
        name: "search".into(),
        description: "Web search".into(),
        input_schema: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
    });

    // act
    let body = build_ok(req);

    // assert
    assert_eq!(1, body.tools.len());
    assert_eq!("search", body.tools[0].name);
    assert_eq!("Web search", body.tools[0].description);
    assert_eq!(
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        body.tools[0].input_schema,
    );
}

#[rstest]
fn q10_tool_schema_not_json_returns_error_with_tool_name() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.tools.push(fug_types::ToolSchema {
        name: "broken".into(),
        description: "d".into(),
        input_schema: "not-json".into(),
    });

    // act
    let err = build(req).expect_err("build fails");

    // assert
    match err {
        RequestBuildError::ToolSchemaNotJson { tool_name, .. } => {
            assert_eq!("broken", tool_name);
        }
        other => panic!("expected ToolSchemaNotJson, got {other:?}"),
    }
}
