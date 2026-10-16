//! schemars 출력의 Gemini OpenAPI 3.0.3 호환 정정 + 잔여 비호환 키워드 검사.
//!
//! - [`sanitize_schema`] — `$schema` 제거 + `"type": ["X","null"]` → OpenAPI 3.0
//!   `"type":"X","nullable":true` 정정 (in-place).
//! - [`check_schema_compat`] — `$ref` 같은 정정 불가 비호환 키워드 검사.
//!   발견 시 `Err(SchemaCompatError)` — 호출측 (`tools::build_wire_tools`) 이
//!   warn-and-skip (D9) 처리.

use thiserror::Error;

/// schema 호환 부적합. D9 의 minimal 정의 — `$ref` 만 검사. 다른 패턴
/// (`oneOf` / `anyOf` / deep nesting / non-OpenAPI `format`) 은 본 task
/// 범위 밖 (후속 task — Vertex AI 같은 다른 endpoint 추가 시 재검토).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub(super) enum SchemaCompatError {
    #[error(
        "contains unsupported keyword '{keyword}' (Gemini OpenAPI 3.0.3 subset rejects it)"
    )]
    UnsupportedKeyword { keyword: &'static str },
}

/// schemars 출력의 Gemini OpenAPI 3.0.3 비호환 키워드 *in-place 정정* (FUG-85).
///
/// schemars `schema_for!` 가 만든 JSON Schema 는 두 종류의 형식이 Gemini 가
/// 거부하는 형태로 출력된다:
///
/// 1. **`$schema`** (JSON Schema draft URI 메타데이터) — Gemini 의 `parameters`
///    객체에 정의되지 않은 필드라 `Unknown name "$schema"` 로 거부.
/// 2. **`"type": ["X", "null"]`** (JSON Schema draft-07 의 nullable 표현) —
///    OpenAPI 3.0 은 `"type": "X", "nullable": true` 형식만 받는다. Gemini
///    는 `Proto field is not repeating, cannot start list` 로 거부.
///
/// 본 함수는 두 종류 모두 재귀적으로 정정한다. 다른 비호환 키워드 (`$ref` 등)
/// 은 [`check_schema_compat`] 가 별도로 검사 — 본 함수는 *수정 가능* 한 부분만
/// 책임.
///
/// # 예시
///
/// ```ignore
/// use serde_json::json;
/// let mut schema = json!({
///     "$schema": "http://json-schema.org/draft-07/schema#",
///     "type": "object",
///     "properties": {"offset": {"type": ["integer", "null"]}},
/// });
/// // sanitize_schema(&mut schema);
/// // → {"type": "object", "properties": {"offset": {"type": "integer", "nullable": true}}}
/// ```
pub(super) fn sanitize_schema(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("$schema");
            if let Some(scalar_type) = map.get("type").and_then(extract_nullable_scalar) {
                map.insert("type".into(), serde_json::Value::String(scalar_type));
                map.insert("nullable".into(), serde_json::Value::Bool(true));
            }
            for child in map.values_mut() {
                sanitize_schema(child);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                sanitize_schema(item);
            }
        }
        _ => {}
    }
}

/// `"type": [...]` 형태 검사 — 정확히 2 원소이고 그 중 하나가 "null" 이면
/// 나머지 타입 (스칼라) 을 `Some` 으로 반환. 그 외에는 `None` (변경 없음).
fn extract_nullable_scalar(value: &serde_json::Value) -> Option<String> {
    let arr = value.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    let strs: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
    if strs.len() != 2 {
        return None;
    }
    match (strs[0], strs[1]) {
        ("null", other) | (other, "null") => Some(other.to_string()),
        _ => None,
    }
}

/// schema 의 `$ref` 존재 여부 검사 (재귀). `$ref` 가 어느 깊이든 발견되면
/// `Err(UnsupportedKeyword)`. 다른 keyword 는 통과 (M1 minimal).
pub(super) fn check_schema_compat(value: &serde_json::Value) -> Result<(), SchemaCompatError> {
    match value {
        serde_json::Value::Object(map) => {
            if map.contains_key("$ref") {
                return Err(SchemaCompatError::UnsupportedKeyword { keyword: "$ref" });
            }
            for child in map.values() {
                check_schema_compat(child)?;
            }
            Ok(())
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                check_schema_compat(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
