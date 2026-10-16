//! `ToolSchema` → wire `Tool::Function` 변환 + 변환 단계의 *하드* 실패 path.
//!
//! `input_schema` 의 raw JSON string parse 가 실패하면
//! `RequestBuildError::ToolSchemaNotJson` 으로 *데이터화* — ground-truth § 6
//! errors-as-data 정합. tool 이름을 error 안에 보존해 호출자가 원인 식별 가능.

use crate::openai::responses::wire::Tool;

use super::RequestBuildError;

/// `LlmRequest.tools` → wire `Vec<Tool::Function>`. 한 `ToolSchema` 의 JSON
/// parse 실패는 즉시 `Err(ToolSchemaNotJson)` — 일부 tool 만 통과시키지 않고
/// 전체를 rollback.
pub(in crate::openai::responses) fn build_tools(
    tools: Vec<fug_types::ToolSchema>,
) -> Result<Vec<Tool>, RequestBuildError> {
    let mut out = Vec::new();
    for t in tools {
        let parameters: serde_json::Value = serde_json::from_str(&t.input_schema).map_err(|e| {
            RequestBuildError::ToolSchemaNotJson {
                tool_name: t.name.clone(),
                source: e,
            }
        })?;
        out.push(Tool::Function {
            name: t.name,
            description: t.description,
            parameters,
            strict: None,
        });
    }
    Ok(out)
}
