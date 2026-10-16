//! `SubAgentTool::schema` 의 default helper.
//!
//! `SubAgentArgs` 의 1 field (`prompt: string`) 에 정합한 JSON Schema 문자열.
//! user 가 *별 schema* 원하면 [`crate::SubAgentTool`] 의 newtype wrapper + 자기
//! `Tool` impl 로 우회 (본 helper 외 변종 미제공 — § 3 얇은 책임).

use fug_types::ToolSchema;

/// `prompt: string` 1 field JSON Schema 의 [`ToolSchema`] 생성 helper.
///
/// `name` / `description` 은 caller 가 지정 — sub-agent 종류 별로 LLM 에 명시되는
/// *역할 단서* (e.g., `name = "code_reviewer_agent"`, `description = "Reviews
/// a single Rust source file..."`).
///
/// `input_schema` 는 raw JSON 문자열 — fug-types 의 [`ToolSchema`] 가 검증 안 함
/// (driver / LLM 측 책임).
///
/// # 예시
///
/// ```
/// use fug_tools::subagent::default_schema;
///
/// let schema = default_schema("sub_agent", "Spawn a sub-agent to handle a sub-task.");
/// assert_eq!("sub_agent", schema.name);
/// assert!(schema.input_schema.contains("\"prompt\""));
/// assert!(schema.input_schema.contains("\"required\""));
/// ```
pub fn default_schema(name: impl Into<String>, description: impl Into<String>) -> ToolSchema {
    ToolSchema {
        name: name.into(),
        description: description.into(),
        input_schema: PROMPT_INPUT_SCHEMA.into(),
    }
}

/// 본 helper 의 *프롬프트 1 field* JSON Schema raw 문자열.
///
/// 별 자리에서 *동일 schema* 참조해야 할 자리 (e.g., 통합 테스트의 round-trip
/// 검증) 가 발견되면 `pub` 으로 올리자.
const PROMPT_INPUT_SCHEMA: &str = r#"{"type":"object","properties":{"prompt":{"type":"string","description":"User prompt to send to the sub-agent."}},"required":["prompt"]}"#;

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn default_schema_carries_caller_name_and_description() {
        // act
        let schema = default_schema("reviewer", "Reviews a file.");

        // assert
        assert_eq!("reviewer", schema.name);
        assert_eq!("Reviews a file.", schema.description);
    }

    #[rstest]
    fn default_schema_input_schema_declares_prompt_field_as_required() {
        // arrange + act
        let schema = default_schema("x", "y");

        // assert — JSON Schema 형태 회귀 (Tool::schema 의 *Anthropic / OpenAI
        // wire 모두 호환* 의 minimum form).
        let parsed: serde_json::Value =
            serde_json::from_str(&schema.input_schema).expect("input_schema must parse as JSON");
        assert_eq!(parsed["type"], "object");
        assert_eq!(parsed["properties"]["prompt"]["type"], "string");
        assert_eq!(parsed["required"], serde_json::json!(["prompt"]));
    }
}
