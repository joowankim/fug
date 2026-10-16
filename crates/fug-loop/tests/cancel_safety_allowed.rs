//! `ChatToolRegistry` / `TaskToolRegistry` 가 *Unsafe / RequiresCleanup 도구 등록
//! OK* 회귀 — pub API 진입점 통합 자리 (FUG-55).
//!
//! FUG-55 이전: chat 만 Safe 거부 (`Err(UnsafeNotAllowed)`), task 는 모두 허용.
//! FUG-55 이후: 양쪽 모두 허용. typed registry API 차이 (각 별 type) 라 함수
//! 4개로 분리 (chat × Unsafe/RequiresCleanup + task × Unsafe/RequiresCleanup).
//!
//! `MockTool` 은 `fug_kernel` base 의 re-export — chat / task 양쪽 동일 type,
//! 단일 import.

use fug_kernel::MockTool;
use fug_loop::chat::ChatToolRegistry;
use fug_loop::task::TaskToolRegistry;
use fug_types::{CancelSafety, ToolError};
use serde_json::Value;

#[test]
fn chat_registering_unsafe_tool_succeeds() {
    // arrange — Unsafe 도구 (FUG-55 이전 거부, 이후 허용).
    let tool: MockTool<Value, Value> =
        MockTool::new("danger", |a: Value| async move { Ok::<Value, ToolError>(a) })
            .with_cancel_safety(CancelSafety::Unsafe);
    let mut registry = ChatToolRegistry::new();

    // act
    let result = registry.register(tool);

    // assert
    assert!(result.is_ok(), "chat Unsafe register OK (FUG-55)");
    assert_eq!(1, registry.len());
    assert!(registry.find("danger").is_some());
}

#[test]
fn chat_registering_requires_cleanup_tool_succeeds() {
    // arrange — RequiresCleanup 도구 (FUG-55 이전 거부, 이후 허용).
    let tool: MockTool<Value, Value> = MockTool::new(
        "cleanup-needed",
        |a: Value| async move { Ok::<Value, ToolError>(a) },
    )
    .with_cancel_safety(CancelSafety::RequiresCleanup);
    let mut registry = ChatToolRegistry::new();

    // act
    let result = registry.register(tool);

    // assert
    assert!(result.is_ok(), "chat RequiresCleanup register OK (FUG-55)");
    assert!(registry.find("cleanup-needed").is_some());
}

#[test]
fn task_registering_unsafe_tool_succeeds() {
    // arrange — task 는 FUG-55 와 무관 *원래부터* 허용 (T-9).
    let tool: MockTool<Value, Value> =
        MockTool::new("danger", |a: Value| async move { Ok::<Value, ToolError>(a) })
            .with_cancel_safety(CancelSafety::Unsafe);
    let mut registry = TaskToolRegistry::new();

    // act
    let result = registry.register(tool);

    // assert
    assert!(result.is_ok(), "task Unsafe register OK (T-9)");
    assert_eq!(1, registry.len());
    assert!(registry.find("danger").is_some());
}

#[test]
fn task_registering_requires_cleanup_tool_succeeds() {
    // arrange — RequiresCleanup 도 task 정책상 허용 (T-9 + heavy cleanup 자리).
    let tool: MockTool<Value, Value> = MockTool::new(
        "cleanup-needed",
        |a: Value| async move { Ok::<Value, ToolError>(a) },
    )
    .with_cancel_safety(CancelSafety::RequiresCleanup);
    let mut registry = TaskToolRegistry::new();

    // act
    let result = registry.register(tool);

    // assert
    assert!(
        result.is_ok(),
        "task RequiresCleanup register OK (T-9 + heavy cleanup)"
    );
    assert!(registry.find("cleanup-needed").is_some());
}

#[test]
fn chat_registry_default_is_empty() {
    // arrange + act — `ChatToolRegistry::default()` 자리 회귀 (coverage 보강).
    let registry: ChatToolRegistry = Default::default();

    // assert
    assert!(registry.is_empty());
    assert_eq!(0, registry.len());
}

#[test]
fn task_registry_default_is_empty() {
    // arrange + act — `TaskToolRegistry::default()` 자리 회귀 (coverage 보강).
    let registry: TaskToolRegistry = Default::default();

    // assert
    assert!(registry.is_empty());
    assert_eq!(0, registry.len());
}
