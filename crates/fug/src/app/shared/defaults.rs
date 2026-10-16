//! *default 4 tool* (`bash` / `read` / `write` / `edit`) 조립 자리 (FUG-63, chat·task 공유).
//!
//! 자리 분리:
//! - **fug-tools** = `BashTool` / `ReadTool` / `WriteTool` / `EditTool` 의 *struct 만*
//!   export. chat / task 도메인 *모름* (ground-truth § 3 *얕은 책임*).
//! - **본 module** = 두 진입의 registry (`ChatToolRegistry` / `TaskToolRegistry`)
//!   위에서 *같은 4 builtin 을 default 로 등록*. tool set 은 동일하나 registry
//!   타입이 달라 함수가 2개 — registry 통합(fug-loop FUG-56) 후 generic 1개로 합칠 자리.
//!
//! subagent 는 default 에 *부재* — factory 가 application-specific (LLM /
//! system_prompt / tools 사용자 정의 자리) 라 단일 default 형태 부재 (FUG-63 D2).

use fug_loop::chat::{ChatToolRegistry, ChatToolRegistryError};
use fug_loop::task::{TaskToolRegistry, TaskToolRegistryError};
use fug_tools::bash::BashTool;
use fug_tools::edit::EditTool;
use fug_tools::read::ReadTool;
use fug_tools::write::WriteTool;

/// chat 의 *default 4 tool* (`bash` / `read` / `write` / `edit`) 을 등록한다.
///
/// 호출자는 *`--no-default-tools` flag 부재 시* 본 helper 1회 호출. flag 활성 시
/// 호출 0 + registry 빈 상태 보존.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::ChatToolRegistry;
/// use fug::app::shared::defaults::register_chat_default_tools;
///
/// let mut registry = ChatToolRegistry::new();
/// register_chat_default_tools(&mut registry).expect("default 4 tool 등록 성공");
/// assert_eq!(4, registry.len());
/// ```
///
/// # Errors
///
/// - 같은 이름 tool 이 이미 등록되어 있으면 [`ChatToolRegistryError::DuplicateName`].
///   호출자가 *빈 registry* 에 본 helper 를 가장 먼저 호출하는 패턴 권장.
pub fn register_chat_default_tools(
    registry: &mut ChatToolRegistry,
) -> Result<(), ChatToolRegistryError> {
    registry.register(BashTool)?;
    registry.register(ReadTool)?;
    registry.register(WriteTool)?;
    registry.register(EditTool)?;
    Ok(())
}

/// task 의 *default 4 tool* 을 등록한다 — [`register_chat_default_tools`] 와 동일
/// tool set, `TaskToolRegistry` 자리.
///
/// # Errors
///
/// - 같은 이름 tool 중복 시 [`TaskToolRegistryError::DuplicateName`].
pub fn register_task_default_tools(
    registry: &mut TaskToolRegistry,
) -> Result<(), TaskToolRegistryError> {
    registry.register(BashTool)?;
    registry.register(ReadTool)?;
    registry.register(WriteTool)?;
    registry.register(EditTool)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_chat_default_tools_registers_four_tools_named_bash_read_write_edit() {
        // arrange — 빈 ChatToolRegistry.
        let mut registry = ChatToolRegistry::new();

        // act — default 4 tool 등록.
        register_chat_default_tools(&mut registry).expect("register succeeds on empty registry");

        // assert — 4 tool name 정합 (FUG-63 D2 — bash/read/write/edit, subagent 제외).
        assert_eq!(4, registry.len());
        assert!(registry.find("bash").is_some());
        assert!(registry.find("read").is_some());
        assert!(registry.find("write").is_some());
        assert!(registry.find("edit").is_some());
    }

    #[test]
    fn register_chat_default_tools_on_non_empty_registry_returns_duplicate_error() {
        // arrange — 이미 BashTool 이 등록된 registry.
        let mut registry = ChatToolRegistry::new();
        registry.register(BashTool).expect("first register succeeds");

        // act — default 4 tool 시도.
        let result = register_chat_default_tools(&mut registry);

        // assert — 첫 tool (bash) 에서 duplicate 차단.
        let Err(ChatToolRegistryError::DuplicateName { tool_name }) = result else {
            panic!("expected DuplicateName error, got {result:?}");
        };
        assert_eq!("bash", tool_name);
    }

    #[test]
    fn register_task_default_tools_registers_four_tools() {
        // arrange + act — 빈 TaskToolRegistry.
        let mut registry = TaskToolRegistry::new();
        register_task_default_tools(&mut registry).expect("register succeeds on empty registry");

        // assert — chat 과 동일 4 tool set (T-9 정합).
        assert_eq!(4, registry.len());
        assert!(registry.find("bash").is_some());
        assert!(registry.find("read").is_some());
        assert!(registry.find("write").is_some());
        assert!(registry.find("edit").is_some());
    }

    #[test]
    fn register_task_default_tools_on_non_empty_registry_returns_duplicate_error() {
        // arrange — 이미 BashTool 등록.
        let mut registry = TaskToolRegistry::new();
        registry.register(BashTool).expect("first register succeeds");

        // act
        let result = register_task_default_tools(&mut registry);

        // assert
        let Err(TaskToolRegistryError::DuplicateName { tool_name }) = result else {
            panic!("expected DuplicateName error, got {result:?}");
        };
        assert_eq!("bash", tool_name);
    }
}
