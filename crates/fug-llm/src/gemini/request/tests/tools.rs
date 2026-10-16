//! `tools` → wire `Tool` wrapper + schema warn-and-skip 회귀.

use fug_types::{LlmRequest, ToolSchema};
use rstest::rstest;
use serde_json::json;

use crate::gemini::request::RequestBuildError;
use crate::gemini::request::build;
use crate::gemini::request::tools::build_wire_tools;

use super::build_ok;

// ─── tools → functionDeclarations + schema fallback ─────────────

#[rstest]
fn tools_wrapped_into_single_function_declarations_entry() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.tools.push(ToolSchema {
        name: "search".into(),
        description: "Web search".into(),
        input_schema: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
    });
    req.tools.push(ToolSchema {
        name: "calc".into(),
        description: "Math".into(),
        input_schema: r#"{"type":"object"}"#.into(),
    });

    // act
    let built = build_ok(req);

    // assert — wire tools 는 1개 wrapper, functionDeclarations 는 2.
    assert_eq!(1, built.body.tools.len());
    assert_eq!(2, built.body.tools[0].function_declarations.len());
    assert!(built.warnings.is_empty());
}

#[rstest]
fn schema_with_ref_at_top_level_skips_tool_and_emits_warning() {
    // arrange — $ref 포함 tool 1 + 정상 tool 1.
    let mut req = LlmRequest::new("m");
    req.tools.push(ToolSchema {
        name: "ref_tool".into(),
        description: "broken".into(),
        input_schema: r##"{"$ref":"#/defs/Foo"}"##.into(),
    });
    req.tools.push(ToolSchema {
        name: "ok_tool".into(),
        description: "fine".into(),
        input_schema: r#"{"type":"object"}"#.into(),
    });

    // act
    let built = build_ok(req);

    // assert — 정상 tool 만 declarations 에, warning 1.
    assert_eq!(1, built.body.tools.len());
    assert_eq!(1, built.body.tools[0].function_declarations.len());
    assert_eq!("ok_tool", built.body.tools[0].function_declarations[0].name);
    assert_eq!(1, built.warnings.len());
    assert!(built.warnings[0].contains("ref_tool"));
    assert!(built.warnings[0].contains("schema incompatible"));
    assert!(built.warnings[0].contains("$ref"));
}

#[rstest]
fn schema_with_nested_ref_also_rejected() {
    // arrange — $ref 가 properties 안 깊은 곳에 위치.
    let mut req = LlmRequest::new("m");
    req.tools.push(ToolSchema {
        name: "deep".into(),
        description: "d".into(),
        input_schema: r##"{"type":"object","properties":{"x":{"$ref":"#/defs/X"}}}"##.into(),
    });

    // act
    let built = build_ok(req);

    // assert — tool skip, wire tools 빈.
    assert!(built.body.tools.is_empty());
    assert_eq!(1, built.warnings.len());
}

#[rstest]
fn all_tools_skipped_results_in_empty_wire_tools() {
    // arrange — 모든 tool 이 $ref 포함.
    let mut req = LlmRequest::new("m");
    req.tools.push(ToolSchema {
        name: "a".into(),
        description: "d".into(),
        input_schema: r##"{"$ref":"#/x"}"##.into(),
    });

    // act
    let built = build_ok(req);

    // assert
    assert!(built.body.tools.is_empty());
    assert_eq!(1, built.warnings.len());
}

#[rstest]
fn tool_schema_not_json_returns_error_with_tool_name() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.tools.push(ToolSchema {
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

#[rstest]
fn build_wire_tools_accepts_schemars_default_output() {
    // arrange — schemars `schema_for!` 의 표준 출력 (BashArgs / ReadArgs
    // 모양 재현). 본 PR 이전에는 — wire 합성 후 Gemini 가 400 거부 (root
    // cause). 본 회귀 — sanitize 단계에서 정정되어 *통과* 보장.
    let bash_like = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": "BashArgs",
        "type": "object",
        "properties": {"command": {"type": "string"}},
        "required": ["command"],
    });
    let read_like = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": "ReadArgs",
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "offset": {"type": ["integer", "null"], "format": "uint64"},
        },
        "required": ["path"],
    });
    let tools = vec![
        ToolSchema {
            name: "bash".into(),
            description: "".into(),
            input_schema: bash_like.to_string(),
        },
        ToolSchema {
            name: "read".into(),
            description: "".into(),
            input_schema: read_like.to_string(),
        },
    ];
    let mut warnings: Vec<String> = Vec::new();

    // act
    let wire_tools =
        build_wire_tools(tools, &mut warnings).expect("build_wire_tools succeeds");

    // assert — 두 tool 모두 통과 (skip 없음) + warning 0.
    assert!(warnings.is_empty());
    assert_eq!(1, wire_tools.len());
    let decls = &wire_tools[0].function_declarations;
    assert_eq!(2, decls.len());
    // $schema 제거 + nullable 변환 회귀.
    let read_params = &decls
        .iter()
        .find(|d| d.name == "read")
        .expect("read tool present")
        .parameters;
    assert!(read_params.get("$schema").is_none());
    assert_eq!(
        json!({"type": "integer", "nullable": true, "format": "uint64"}),
        read_params["properties"]["offset"]
    );
}
