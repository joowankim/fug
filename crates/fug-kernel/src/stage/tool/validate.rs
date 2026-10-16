//! C2 Tool-Stage — schema validate.
//!
//! design ref: `docs/concept/04-stages.md § C2 validate`.
//!
//! `UnvalidatedCall::validate(self, tool)` transition 메서드 — self 소비라
//! 검증 안 한 호출이 *컴파일 안 됨* (I9). `ErasedTool::validate_args` 가 raw
//! JSON 을 typed `T::Args` 로 round-trip 한 정규화 `Value` 를 반환.

use fug_types::ToolError;
use serde_json::Value;

use crate::tool::ErasedTool;
use crate::typestate::call::{UnvalidatedCall, ValidatedCall};

impl UnvalidatedCall {
    /// C2 Tool-Stage — schema 검증을 거쳐 `ValidatedCall<Value>` 로 진입.
    ///
    /// `tool` 의 `validate_args` 가 raw JSON 을 typed Args 로 deserialize 후
    /// 정규화된 `serde_json::Value` 로 round-trip. 실패 시
    /// `ToolError::InvalidArgs` 데이터화 (I6).
    ///
    /// # Required practices
    ///
    /// - self 소비 — 동일 `UnvalidatedCall` 의 두 번째 validate 호출이 *컴파일
    ///   거부* (I9 enforcement).
    /// - 본 메서드는 `ValidatedCall<Value>` *단일 instantiation* 반환 — fug-kernel
    ///   내부 pipeline 이 erased 경로라 A 가 항상 Value. typed 경로 진입 시 별
    ///   메서드 (현 시점 부재) 필요.
    ///
    /// # 예시 (시그니처 컴파일 확인용)
    ///
    /// ```rust,no_run
    /// # use fug_kernel::{EchoTool, ToolAdapter, ErasedTool, UnvalidatedCall};
    /// let adapter = ToolAdapter(EchoTool);
    /// let erased: &dyn ErasedTool = &adapter;
    /// let call = UnvalidatedCall {
    ///     tool_name: "echo".into(),
    ///     raw_args: "{}".into(),
    /// };
    /// let _ = call.validate(erased);
    /// ```
    pub fn validate(self, tool: &dyn ErasedTool) -> Result<ValidatedCall<Value>, ToolError> {
        let args = tool.validate_args(&self.raw_args)?;
        Ok(ValidatedCall {
            tool_name: self.tool_name,
            args,
        })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use crate::testing::EchoTool;
    use crate::tool::ToolAdapter;

    use super::*;

    #[rstest]
    fn unvalidated_call_validate_returns_validated_call_on_success() {
        // arrange — EchoTool::Args = Value 라 어떤 raw JSON 도 통과.
        let adapter = ToolAdapter(EchoTool);
        let erased: &dyn ErasedTool = &adapter;
        let call = UnvalidatedCall {
            tool_name: "echo".into(),
            raw_args: r#"{"k":"v"}"#.into(),
        };

        // act
        let validated = call.validate(erased).expect("valid JSON should pass");

        // assert — tool_name 보존 + args 가 정규화 Value 로.
        assert_eq!("echo", validated.tool_name);
        assert_eq!(json!({"k": "v"}), validated.args);
    }

    #[rstest]
    fn unvalidated_call_validate_returns_invalid_args_on_malformed_json() {
        // arrange — `{` 만 보낸 malformed JSON.
        let adapter = ToolAdapter(EchoTool);
        let erased: &dyn ErasedTool = &adapter;
        let call = UnvalidatedCall {
            tool_name: "echo".into(),
            raw_args: "{".into(),
        };

        // act
        let result = call.validate(erased);

        // assert
        assert!(matches!(result, Err(ToolError::InvalidArgs { .. })));
    }
}
