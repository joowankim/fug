//! `ChatToolRegistry` / `TaskToolRegistry` 의 *DuplicateName* 회귀 — pub API
//! 진입점 통합 자리.
//!
//! chat / task 의 *공통 행동* (이름 중복 차단) — typed registry API 가 각 별
//! type / 별 error variant 라 함수 2개로 분리 (rstest case 분기로 묶기엔 type
//! 차이 어색).

use fug_kernel::{EchoTool, ErasedTool, ToolAdapter};
use fug_loop::chat::{ChatToolRegistry, ChatToolRegistryError};
use fug_loop::task::{TaskToolRegistry, TaskToolRegistryError};

#[test]
fn chat_registering_same_name_twice_returns_duplicate_name_error() {
    // arrange — EchoTool ("echo") 두 번 등록 시도 (chat 측 registry).
    let mut registry = ChatToolRegistry::new();
    registry
        .register(EchoTool)
        .expect("first register succeeds");

    // act
    let second = registry.register(EchoTool);

    // assert
    assert_eq!(
        Err(ChatToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        }),
        second,
    );
    assert_eq!(1, registry.len(), "두 번째 시도는 등록 안 됨");
}

#[test]
fn task_registering_same_name_twice_returns_duplicate_name_error() {
    // arrange — EchoTool ("echo") 두 번 등록 시도 (task 측 registry).
    let mut registry = TaskToolRegistry::new();
    registry
        .register(EchoTool)
        .expect("first register succeeds");

    // act
    let second = registry.register(EchoTool);

    // assert
    assert_eq!(
        Err(TaskToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        }),
        second,
    );
    assert_eq!(1, registry.len(), "두 번째 시도는 등록 안 됨");
}

// FUG-65 — `register_erased` 추가 API 의 회귀. MCP 어댑터 (런타임 schema tool)
// 의 `Box<dyn ErasedTool>` 진입 경로 검증.

#[test]
fn chat_register_erased_inserts_box_when_name_unique() {
    // arrange
    let mut registry = ChatToolRegistry::new();
    let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

    // act
    registry
        .register_erased(erased)
        .expect("first register_erased succeeds");

    // assert
    assert_eq!(1, registry.len());
    assert!(registry.find("echo").is_some());
}

#[test]
fn chat_register_erased_returns_duplicate_name_error_on_conflict() {
    // arrange — register (T: Tool) 와 register_erased (Box<dyn>) 의 이름 충돌
    // 자리 — 두 진입점이 *동일 invariant* (name 중복 차단) 공유 회귀.
    let mut registry = ChatToolRegistry::new();
    registry.register(EchoTool).expect("first register");
    let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

    // act
    let second = registry.register_erased(erased);

    // assert
    assert_eq!(
        Err(ChatToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        }),
        second,
    );
    assert_eq!(1, registry.len(), "duplicate erased 시도는 등록 안 됨");
}

#[test]
fn task_register_erased_inserts_box_when_name_unique() {
    // arrange
    let mut registry = TaskToolRegistry::new();
    let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

    // act
    registry
        .register_erased(erased)
        .expect("first register_erased succeeds");

    // assert
    assert_eq!(1, registry.len());
    assert!(registry.find("echo").is_some());
}

#[test]
fn task_register_erased_returns_duplicate_name_error_on_conflict() {
    // arrange
    let mut registry = TaskToolRegistry::new();
    registry.register(EchoTool).expect("first register");
    let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

    // act
    let second = registry.register_erased(erased);

    // assert
    assert_eq!(
        Err(TaskToolRegistryError::DuplicateName {
            tool_name: "echo".into(),
        }),
        second,
    );
    assert_eq!(1, registry.len());
}
