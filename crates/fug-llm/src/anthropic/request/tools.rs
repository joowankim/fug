//! Tools schema 변환 helper.
//!
//! fug-types `ToolSchema.input_schema` (raw JSON `String`) 를
//! `serde_json::Value` 로 parse 해 wire `ToolSchema` 로 옮긴다. parse
//! 실패 시 `RequestBuildError::ToolSchemaNotJson` 으로 데이터화.

use super::super::wire::ToolSchema;
use super::RequestBuildError;

/// fug-types `ToolSchema` (input_schema: String) → wire `ToolSchema`
/// (input_schema: Value). parse 실패 시 `ToolSchemaNotJson`.
pub(super) fn to_wire_tool(t: fug_types::ToolSchema) -> Result<ToolSchema, RequestBuildError> {
    let input_schema: serde_json::Value = serde_json::from_str(&t.input_schema).map_err(|e| {
        RequestBuildError::ToolSchemaNotJson {
            tool_name: t.name.clone(),
            source: e,
        }
    })?;
    Ok(ToolSchema {
        name: t.name,
        description: t.description,
        input_schema,
    })
}
