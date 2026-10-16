//! `ToolSchema` 시퀀스 → wire `Tool { functionDeclarations: [...] }` 변환.
//!
//! schema 정정 ([`super::schema::sanitize_schema`]) 후 잔여 비호환 검사
//! ([`super::schema::check_schema_compat`]) — 부적합 tool 만 skip + warnings
//! 누적 (D9 warn-and-skip 패턴).

use fug_types::ToolSchema;

use crate::gemini::wire::{FunctionDeclaration, Tool};

use super::schema::{check_schema_compat, sanitize_schema};
use super::RequestBuildError;

/// `tools` → wrapper `Tool { functionDeclarations: [...] }`. schema 호환
/// 부적합 (D9) 시 — 그 tool 만 skip + warnings 누적, 나머지는 정상.
/// 모든 tool skip 시 wire tools 빈 Vec (필드 부재).
///
/// FUG-85: parse 직후 [`super::schema::sanitize_schema`] 로 schemars 자동 출력의
/// `$schema` / nullable type array 를 OpenAPI 3.0 호환 형식으로 정정한 뒤
/// [`super::schema::check_schema_compat`] (남은 비호환 — `$ref` 등) 를 검사한다.
pub(super) fn build_wire_tools(
    tools: Vec<ToolSchema>,
    warnings: &mut Vec<String>,
) -> Result<Vec<Tool>, RequestBuildError> {
    let mut function_declarations: Vec<FunctionDeclaration> = Vec::new();
    for tool in tools {
        let mut parsed: serde_json::Value =
            serde_json::from_str(&tool.input_schema).map_err(|e| {
                RequestBuildError::ToolSchemaNotJson {
                    tool_name: tool.name.clone(),
                    source: e,
                }
            })?;
        sanitize_schema(&mut parsed);
        match check_schema_compat(&parsed) {
            Ok(()) => function_declarations.push(FunctionDeclaration {
                name: tool.name,
                description: tool.description,
                parameters: parsed,
            }),
            Err(reason) => warnings.push(format!(
                "gemini: tool '{}' schema incompatible: {reason}",
                tool.name
            )),
        }
    }
    if function_declarations.is_empty() {
        Ok(Vec::new())
    } else {
        Ok(vec![Tool {
            function_declarations,
        }])
    }
}
