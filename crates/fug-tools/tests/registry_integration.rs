//! S4 — `SubAgentTool` 의 `TaskToolRegistry::register` 통과 회귀 (T-9 —
//! cancel_safety::RequiresCleanup 도 task 정책에서 허용).
//!
//! chat-loop (`ChatToolRegistry`) 측 등록은 FUG-55 후 *허용* — chat 차원
//! cancel_safety 검증 폐기. chat registry 회귀 자리는 fug-loop crate 의
//! `tests/cancel_safety_allowed.rs` (FUG-55) 에 통합 — 본 crate 의 chat-loop
//! 의존선 부재로 본 파일은 task 측만 검증.

use std::sync::Arc;

use async_trait::async_trait;
use rstest::rstest;

use fug_tools::subagent::{SubAgentFactory, SubAgentTool};
use fug_loop::task::testing::{single_reply, MockClock};
use fug_loop::task::{IdleTask, TaskToolRegistry};
use fug_types::NoCustom;

struct AnyFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for AnyFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        IdleTask::<NoCustom>::builder()
            .llm(single_reply("noop"))
            .clock(MockClock)
            .build()
            .await
    }
}

#[rstest]
fn sub_agent_tool_registers_into_task_tool_registry_with_requires_cleanup_safety() {
    // arrange
    let tool = SubAgentTool::<NoCustom>::new("agent_a", "Test agent.", Arc::new(AnyFactory));
    let mut registry = TaskToolRegistry::new();

    // act
    let result = registry.register(tool);

    // assert — T-9: TaskToolRegistry 가 RequiresCleanup 도구 등록 허용.
    assert!(
        result.is_ok(),
        "TaskToolRegistry 가 RequiresCleanup SubAgentTool 등록 허용. got: {result:?}"
    );
    assert!(
        registry.find("agent_a").is_some(),
        "등록 후 name lookup 가능"
    );
}

#[rstest]
fn registering_same_sub_agent_name_twice_yields_duplicate_name_error() {
    // arrange — TaskToolRegistry 의 *이름 중복 차단* 정책이 SubAgentTool 에도 적용.
    let factory: Arc<dyn SubAgentFactory<NoCustom>> = Arc::new(AnyFactory);
    let tool1 =
        SubAgentTool::<NoCustom>::new("dup_name", "First.", factory.clone());
    let tool2 = SubAgentTool::<NoCustom>::new("dup_name", "Second.", factory);
    let mut registry = TaskToolRegistry::new();
    registry
        .register(tool1)
        .expect("first SubAgentTool register OK");

    // act
    let result = registry.register(tool2);

    // assert
    assert!(
        result.is_err(),
        "같은 name 중복 등록 → 에러. got: {result:?}"
    );
}
