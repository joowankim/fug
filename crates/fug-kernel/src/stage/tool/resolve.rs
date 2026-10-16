//! C1 Tool-Stage — tool name → registry lookup.
//!
//! design ref: `docs/concept/04-stages.md § C1 resolve`.
//!
//! 본 단계는 *typestate 전이가 없는* pure sync lookup. 실패는
//! `ToolError::NotFound { name }` 로 데이터화 (I6) — C6 finalize 가 합류해
//! `ToolResult { is_error: true }` 생성.

use fug_types::ToolError;

use crate::tool::{ErasedTool, ToolRegistry};

/// registry 에서 tool 을 찾고 미등록이면 `NotFound` 데이터화.
///
/// `'r` 는 registry 의 borrow 수명 — 반환된 `&dyn ErasedTool` 가 같은 수명에
/// 묶임. 호출자 (process_tool_call) 는 registry 가 *call lifetime* 동안 살아
/// 있음을 보장 (StageCtx 가 동일 lifetime).
pub(super) fn resolve<'r>(
    registry: &'r ToolRegistry,
    name: &str,
) -> Result<&'r dyn ErasedTool, ToolError> {
    registry.find(name).ok_or_else(|| ToolError::NotFound {
        name: name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use crate::testing::EchoTool;

    use super::*;

    #[rstest]
    fn resolve_returns_tool_when_registered() {
        // arrange
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);

        // act
        let tool = resolve(&registry, "echo").expect("echo registered");

        // assert
        assert_eq!("echo", tool.name());
    }

    #[rstest]
    fn resolve_returns_not_found_when_missing() {
        // arrange
        let registry = ToolRegistry::new();

        // act
        let result = resolve(&registry, "missing");

        // assert
        assert!(matches!(
            result,
            Err(ToolError::NotFound { ref name }) if name == "missing"
        ));
    }
}
