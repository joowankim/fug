//! `TaskToolRegistry` — task 정책 wrapper (이름 중복 차단 *만*, cancel_safety
//! 제한 없음).
//!
//! kernel base `ToolRegistry` 는 *정책 검증 없는 base*. task 정책은 chat 과
//! *정반대* — *모든 cancel_safety 허용* (T-9). batch / 자동화 시나리오에서
//! heavy cleanup 도구 (file write, network publish, subprocess 등) 사용 필수.
//!
//! chat (η-1) 와의 차이:
//!
//! | 측면 | chat | task (θ-1) |
//! |---|---|---|
//! | cancel_safety = Safe | OK | OK |
//! | cancel_safety = Unsafe / RequiresCleanup | OK (FUG-55 이후 — registry 정책 폐기) | *허용* (T-9, 원래부터) |
//! | 같은 이름 중복 | `DuplicateName` 거부 | `DuplicateName` 거부 (동일) |
//!
//! FUG-55 이후 chat 측 registry 가 *task 와 행동 동일* — application 측 정책은
//! `ChatBehavior::before_tool` slot (η-2b) 자리. 향후 (θ-2a) 진입 시 *경고 표면*
//! (예: `register_strict` 변종) 추가 검토.

use fug_kernel::{ErasedTool, Tool, ToolRegistry};
use thiserror::Error;

/// task 측 tool registry — 같은 이름 중복 차단 *만* (cancel_safety 제한 없음).
///
/// kernel base [`ToolRegistry`] 를 *위임* — 중복 검사만 wrapper 책임.
///
/// # 예시
///
/// ```
/// use fug_loop::task::TaskToolRegistry;
/// use fug_kernel::EchoTool;
///
/// let mut registry = TaskToolRegistry::new();
/// registry.register(EchoTool).expect("any cancel_safety register succeeds");
/// assert!(registry.find("echo").is_some());
/// ```
pub struct TaskToolRegistry {
    inner: ToolRegistry,
}

impl TaskToolRegistry {
    /// 빈 registry.
    pub fn new() -> Self {
        Self {
            inner: ToolRegistry::new(),
        }
    }

    /// Tool 등록. cancel_safety 검사 *없음* (T-9). 같은 이름 중복만 차단.
    ///
    /// # Errors
    ///
    /// - 같은 이름 이미 등록 → [`TaskToolRegistryError::DuplicateName`].
    pub fn register<T: Tool>(&mut self, tool: T) -> Result<(), TaskToolRegistryError> {
        if self.inner.find(tool.name()).is_some() {
            return Err(TaskToolRegistryError::DuplicateName {
                tool_name: tool.name().to_string(),
            });
        }
        self.inner.register(tool);
        Ok(())
    }

    /// 이미 `Box<dyn ErasedTool>` 으로 erase 된 tool 등록 — MCP 어댑터 (FUG-65)
    /// 등 *런타임 schema* tool 의 합류 자리. [`Self::register`] 의 `T: Tool`
    /// 진입과 정책 동일 — 같은 이름 중복 차단.
    ///
    /// # Errors
    ///
    /// - 같은 이름 이미 등록 → [`TaskToolRegistryError::DuplicateName`].
    pub fn register_erased(
        &mut self,
        tool: Box<dyn ErasedTool>,
    ) -> Result<(), TaskToolRegistryError> {
        if self.inner.find(tool.name()).is_some() {
            return Err(TaskToolRegistryError::DuplicateName {
                tool_name: tool.name().to_string(),
            });
        }
        self.inner.register_erased(tool);
        Ok(())
    }

    /// name 으로 lookup — base registry 위임.
    pub fn find(&self, name: &str) -> Option<&dyn ErasedTool> {
        self.inner.find(name)
    }

    /// 등록된 tool 수 — 테스트/디버깅 보조.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// 비었는지 여부.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// builder 가 base `ToolRegistry` 를 kernel actor spawn 에 넘길 때 사용.
    ///
    /// `IdleTaskBuilder::build` 가 호출처 — θ-1 commit 6 (builder/idle/active)
    /// 에서 진입.
    #[allow(dead_code)] // commit 6 에서 호출처 진입 — 그 전 commit 의 dead_code lint 회피.
    pub(crate) fn into_inner(self) -> ToolRegistry {
        self.inner
    }
}

impl Default for TaskToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// FUG-69 — `RegisterErased` trait impl. fug `app/shared/mcp` 의 generic register helper
/// 진입 자리. 본 impl 은 inherent `register_erased` 메서드와 *동일 본체* — 호출
/// 측 분기 (inherent vs trait method) 는 type 자리 따라 자연 결정.
impl crate::RegisterErased for TaskToolRegistry {
    type Error = TaskToolRegistryError;

    fn register_erased(
        &mut self,
        tool: Box<dyn ErasedTool>,
    ) -> Result<(), Self::Error> {
        TaskToolRegistry::register_erased(self, tool)
    }
}

/// `TaskToolRegistry::register` 의 정책 위반.
///
/// `#[non_exhaustive]` — 후속 정책 (예: tool 수 한도, strict mode 의 cancel_safety
/// 검사 등) 추가가 외부 코드 비파괴.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum TaskToolRegistryError {
    /// 같은 이름 tool 가 이미 등록됨.
    #[error("task: tool name '{tool_name}' is already registered")]
    DuplicateName {
        /// 중복된 tool 의 이름.
        tool_name: String,
    },
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn task_registry_new_is_empty() {
        // arrange + act
        let registry = TaskToolRegistry::new();

        // assert
        assert!(registry.is_empty());
        assert_eq!(0, registry.len());
        assert!(registry.find("anything").is_none());
    }

    // Safe / Unsafe / RequiresCleanup register 회귀 — `tests/cancel_safety_allowed.rs`
    // (integration, pub API 진입점) 자리로 흡수 (FUG-55 J3 — chat 측과 symmetry).
    // DuplicateName 회귀 — `tests/duplicate_register.rs` (FUG-56 통합 자리) 흡수.

    #[rstest]
    fn task_tool_registry_error_display_duplicate_includes_name() {
        // arrange
        let err = TaskToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("echo"));
        assert!(msg.contains("already registered"));
    }
}
