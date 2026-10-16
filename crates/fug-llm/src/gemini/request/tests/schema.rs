//! `sanitize_schema` + `check_schema_compat` 단독 unit.

use rstest::rstest;
use serde_json::json;

use crate::gemini::request::schema::{check_schema_compat, sanitize_schema, SchemaCompatError};

// ─── check_schema_compat 단독 unit ──────────────────────────────

#[rstest]
#[case(json!({"type": "object"}))]
#[case(json!({"type": "object", "properties": {"x": {"type": ["integer", "null"]}}}))]
#[case(json!({"type": "array", "items": {"type": "string"}}))]
fn check_schema_compat_accepts_openapi_subset(#[case] schema: serde_json::Value) {
    // assert
    assert!(check_schema_compat(&schema).is_ok());
}

#[rstest]
fn check_schema_compat_rejects_top_level_ref() {
    // arrange
    let schema = json!({"$ref": "#/defs/Foo"});

    // act
    let err = check_schema_compat(&schema).expect_err("rejected");

    // assert
    assert_eq!(
        SchemaCompatError::UnsupportedKeyword { keyword: "$ref" },
        err
    );
}

#[rstest]
fn check_schema_compat_rejects_nested_ref_inside_properties() {
    // arrange — 깊은 곳의 $ref 도 탐지.
    let schema = json!({
        "type": "object",
        "properties": {
            "a": {"type": "object", "properties": {"b": {"$ref": "#/x"}}},
        },
    });

    // act
    let err = check_schema_compat(&schema).expect_err("rejected");

    // assert
    assert_eq!(
        SchemaCompatError::UnsupportedKeyword { keyword: "$ref" },
        err
    );
}

#[rstest]
fn check_schema_compat_rejects_ref_inside_array_items() {
    // arrange — array items 안 $ref.
    let schema = json!({
        "type": "array",
        "items": {"$ref": "#/defs/X"},
    });

    // act
    let err = check_schema_compat(&schema).expect_err("rejected");

    // assert
    assert!(matches!(
        err,
        SchemaCompatError::UnsupportedKeyword { keyword: "$ref" }
    ));
}

// ─── sanitize_schema (FUG-85) ──────────────────────────────────────
//
// schemars 출력의 OpenAPI 3.0.3 비호환 키워드를 Gemini 호환 형식으로
// 변환. root cause: Gemini API 가 `$schema` (JSON Schema meta) +
// `"type": ["X", "null"]` (JSON Schema nullable array form) 를 거부
// (HTTP 400). 본 함수는 사용자가 명시 등록한 tool schema 를 *제거 없이*
// wire 합성하기 위해 schemars 의 표준 출력을 OpenAPI 3.0 형식으로
// 정정한다.

#[rstest]
fn sanitize_schema_strips_top_level_dollar_schema() {
    // arrange — schemars `schema_for!` 의 표준 출력 모양.
    let mut schema = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "properties": {"x": {"type": "string"}},
    });

    // act
    sanitize_schema(&mut schema);

    // assert — $schema 제거, 나머지 구조 유지.
    assert_eq!(
        json!({
            "type": "object",
            "properties": {"x": {"type": "string"}},
        }),
        schema
    );
}

#[rstest]
fn sanitize_schema_strips_nested_dollar_schema() {
    // arrange — properties 깊은 곳의 $schema (드물지만 방어 회귀).
    let mut schema = json!({
        "type": "object",
        "properties": {
            "inner": {
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "string",
            },
        },
    });

    // act
    sanitize_schema(&mut schema);

    // assert
    assert_eq!(
        json!({
            "type": "object",
            "properties": {"inner": {"type": "string"}},
        }),
        schema
    );
}

#[rstest]
fn sanitize_schema_converts_nullable_integer_type_array() {
    // arrange — schemars 가 `Option<u64>` → `"type": ["integer", "null"]`.
    // Gemini OpenAPI 3.0 은 `"type": "integer", "nullable": true` 형식 요구.
    let mut schema = json!({
        "type": "object",
        "properties": {
            "offset": {
                "type": ["integer", "null"],
                "format": "uint64",
                "minimum": 0,
            },
        },
    });

    // act
    sanitize_schema(&mut schema);

    // assert — type 스칼라 + nullable: true 추가.
    assert_eq!(
        json!({
            "type": "object",
            "properties": {
                "offset": {
                    "type": "integer",
                    "nullable": true,
                    "format": "uint64",
                    "minimum": 0,
                },
            },
        }),
        schema
    );
}

#[rstest]
fn sanitize_schema_handles_nullable_type_array_in_either_order() {
    // arrange — schemars 가 보통 `[X, "null"]` 순서를 내지만 `["null", X]` 도
    // 표준에서 허용. 본 sanitize 는 양쪽 다 정정.
    let mut schema = json!({
        "type": ["null", "string"],
    });

    // act
    sanitize_schema(&mut schema);

    // assert
    assert_eq!(json!({"type": "string", "nullable": true}), schema);
}

#[rstest]
fn sanitize_schema_leaves_non_nullable_type_array_unchanged() {
    // arrange — `["string", "integer"]` 같은 union type 은 본 sanitize
    // 범위 밖 (Gemini 가 union 자체 거부 — 별 결함). 본 fn 은 *null
    // 포함 2-원소 형태* 만 변환.
    let mut schema = json!({"type": ["string", "integer"]});
    let original = schema.clone();

    // act
    sanitize_schema(&mut schema);

    // assert — 변경 없음.
    assert_eq!(original, schema);
}

#[rstest]
fn sanitize_schema_recurses_into_array_items() {
    // arrange — array items 안 nullable type array.
    let mut schema = json!({
        "type": "array",
        "items": {
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": ["string", "null"],
        },
    });

    // act
    sanitize_schema(&mut schema);

    // assert
    assert_eq!(
        json!({
            "type": "array",
            "items": {"type": "string", "nullable": true},
        }),
        schema
    );
}
