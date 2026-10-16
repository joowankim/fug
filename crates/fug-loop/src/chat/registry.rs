//! `ChatToolRegistry` — chat 측 tool registry (이름 중복 차단).
//!
//! kernel base `ToolRegistry` 는 *정책 검증 없는 base* (08-deferred 항목 5). chat
//! 측은 *이름 중복 차단* 만 정책 — cancel_safety 정책은 *application 측*
//! (`ChatBehavior::before_tool` slot, η-2b) 자리. *interactive abort 안전성* 은
//! kernel C4 grace + `KernelConfig.tool_deadline` 가 처리.
//!
//! η-1 시점 *cancel_safety = Safe 강제* 정책은 FUG-55 에서 폐기 — *kernel
//! 처리 중복 강제* + *코딩 chat agent 자리 봉쇄* 의도치 않은 부작용.
//! task-loop registry 와 *행동 동일* — FUG-56 의 *fug-loop::ToolRegistry 공통
//! 추출* 자리 후보 (deferred — *두 호출자 등장 trigger* 패턴, 본 task 후 자연
//! 진입 검토 자리).

use fug_kernel::{ErasedTool, Tool, ToolRegistry};
use thiserror::Error;

/// chat 측 tool registry — 같은 이름 중복 차단.
///
/// kernel base [`ToolRegistry`] 를 *위임* — 정책 검사만 wrapper 책임.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::ChatToolRegistry;
/// use fug_kernel::EchoTool;
///
/// let mut registry = ChatToolRegistry::new();
/// registry.register(EchoTool).expect("register succeeds");
/// assert!(registry.find("echo").is_some());
/// ```
pub struct ChatToolRegistry {
    inner: ToolRegistry,
}

impl ChatToolRegistry {
    /// 빈 registry.
    pub fn new() -> Self {
        Self {
            inner: ToolRegistry::new(),
        }
    }

    /// Tool 등록. 같은 이름 중복 차단 후 base registry 위임.
    ///
    /// `cancel_safety` 정책 (Unsafe / RequiresCleanup 허용/거부) 은 *application*
    /// (`ChatBehavior::before_tool` slot, η-2b) 자리 — FUG-55 이후 registry 차원
    /// 강제 없음.
    ///
    /// # Errors
    ///
    /// - 같은 이름 이미 등록 → [`ChatToolRegistryError::DuplicateName`].
    pub fn register<T: Tool>(&mut self, tool: T) -> Result<(), ChatToolRegistryError> {
        if self.inner.find(tool.name()).is_some() {
            return Err(ChatToolRegistryError::DuplicateName {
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
    /// - 같은 이름 이미 등록 → [`ChatToolRegistryError::DuplicateName`].
    pub fn register_erased(
        &mut self,
        tool: Box<dyn ErasedTool>,
    ) -> Result<(), ChatToolRegistryError> {
        if self.inner.find(tool.name()).is_some() {
            return Err(ChatToolRegistryError::DuplicateName {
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
    pub(crate) fn into_inner(self) -> ToolRegistry {
        self.inner
    }
}

impl Default for ChatToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// FUG-69 — `RegisterErased` trait impl. fug `app/shared/mcp` 의 generic register helper
/// 진입 자리. 본 impl 은 inherent `register_erased` 메서드와 *동일 본체* — 호출
/// 측 분기 (inherent vs trait method) 는 type 자리 따라 자연 결정.
impl crate::RegisterErased for ChatToolRegistry {
    type Error = ChatToolRegistryError;

    fn register_erased(
        &mut self,
        tool: Box<dyn ErasedTool>,
    ) -> Result<(), Self::Error> {
        ChatToolRegistry::register_erased(self, tool)
    }
}

/// `ChatToolRegistry::register` 의 정책 위반.
///
/// `#[non_exhaustive]` — 후속 정책 (예: tool 수 한도) 추가가 외부 코드 비파괴.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ChatToolRegistryError {
    /// 같은 이름 tool 가 이미 등록됨.
    #[error("chat: tool name '{tool_name}' is already registered")]
    DuplicateName {
        /// 중복된 tool 의 이름.
        tool_name: String,
    },
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    // Safe / Unsafe / RequiresCleanup register 회귀 — `tests/cancel_safety_allowed.rs`
    // (integration, pub API 진입점) 자리로 흡수 (FUG-55 J3, FUG-56 simplify 패턴).
    // DuplicateName 회귀 — `tests/duplicate_register.rs` (FUG-56 통합 자리) 흡수.

    #[rstest]
    fn chat_registry_new_is_empty() {
        // arrange + act
        let registry = ChatToolRegistry::new();

        // assert
        assert!(registry.is_empty());
        assert_eq!(0, registry.len());
        assert!(registry.find("anything").is_none());
    }

    #[rstest]
    fn chat_tool_registry_error_display_duplicate_includes_name() {
        // arrange
        let err = ChatToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("echo"));
        assert!(msg.contains("already registered"));
    }
}
