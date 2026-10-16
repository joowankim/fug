//! `SubAgentTool<C>` — loop-agnostic sub-agent spawn Tool 의 본체.
//!
//! `Tool` impl 의 `execute` 가 매 호출:
//! 1. `factory.build().await` → fresh `IdleTask<C>` 1개 생성.
//! 2. `idle.start_with_text(args.prompt).await` → `ActiveTask<C>` 진입.
//! 3. parent cancel → sub abort 전파 watcher task spawn (`cancel_handle()` 통해).
//! 4. `active.outcome().await` → `(TaskOutcome, IdleTask)` 수령.
//! 5. watcher.abort() + `SubAgentResult` 합성 → return.
//!
//! `cancel_safety` = `RequiresCleanup` *고정* — sub-agent abort 시 commits drain
//! + cleanup tool grace 필요. 양 loop 의 registry 모두 허용 (FUG-55 이후
//!   `ChatToolRegistry` 도 `Safe` 강제 폐기).

use std::sync::Arc;

use async_trait::async_trait;

use fug_kernel::{Tool, ToolExecCtx};
use fug_types::{CancelSafety, CustomMsg, ToolError, ToolSchema};

use super::args::{stop_reason_kind, SubAgentArgs, SubAgentResult};
use super::factory::SubAgentFactory;
use super::schema::default_schema;

/// loop-agnostic sub-agent spawn Tool 의 본체.
///
/// `name` / `description` 은 LLM 에 노출되는 *역할 단서*. `factory` 는 매 호출
/// fresh sub-agent 인스턴스 생성 책임 ([`SubAgentFactory`]).
///
/// # 등록 정책
///
/// - [`fug_loop::task::TaskToolRegistry`]: 허용 (T-9 — cancel_safety 제한 없음).
/// - `fug_loop::chat::ChatToolRegistry`: 허용 (FUG-55 이후 — *registry 차원
///   Safe 만 강제* 폐기. *application 측 정책 자리* 는 `ChatBehavior::before_tool`
///   slot).
///
/// # 예시
///
/// ```rust,no_run
/// use std::sync::Arc;
/// use async_trait::async_trait;
///
/// use fug_kernel::EmptyLlm;
/// use fug_tools::subagent::{SubAgentFactory, SubAgentTool};
/// use fug_loop::task::{IdleTask, TaskToolRegistry};
/// use fug_types::NoCustom;
///
/// struct SearchFactory;
/// #[async_trait]
/// impl SubAgentFactory<NoCustom> for SearchFactory {
///     async fn build(&self) -> IdleTask<NoCustom> {
///         IdleTask::<NoCustom>::builder()
///             .llm(EmptyLlm)
///             .system_prompt("You are a search sub-agent.")
///             .build()
///             .await
///     }
/// }
///
/// let tool = SubAgentTool::<NoCustom>::new(
///     "search_sub_agent",
///     "Spawn a search sub-agent for a sub-task.",
///     Arc::new(SearchFactory),
/// );
/// let mut registry = TaskToolRegistry::new();
/// registry
///     .register(tool)
///     .expect("RequiresCleanup tool 등록은 TaskToolRegistry 에서 허용");
/// ```
pub struct SubAgentTool<C: CustomMsg> {
    name: String,
    description: String,
    factory: Arc<dyn SubAgentFactory<C>>,
}

impl<C: CustomMsg> SubAgentTool<C> {
    /// `name` (LLM tool 식별자) / `description` (LLM 노출 역할 단서) / `factory`
    /// (매 호출 fresh sub-agent 생성) 로 SubAgentTool 생성.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        factory: Arc<dyn SubAgentFactory<C>>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            factory,
        }
    }
}

#[async_trait]
impl<C: CustomMsg> Tool for SubAgentTool<C> {
    type Args = SubAgentArgs;
    type Details = SubAgentResult;

    fn name(&self) -> &str {
        &self.name
    }

    fn schema(&self) -> ToolSchema {
        default_schema(&self.name, &self.description)
    }

    fn cancel_safety(&self) -> CancelSafety {
        CancelSafety::RequiresCleanup
    }

    async fn execute(
        &self,
        args: Self::Args,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        let idle = self.factory.build().await;
        let active = idle.start_with_text(args.prompt).await;

        // `active.outcome().await` 가 self 소비라 outcome 진행 중 abort 호출 불가
        // → cancel_handle() 로 token clone 반출 + 별 task 가 parent.cancelled()
        //   대기 후 sub.cancel() 발동.
        let sub_cancel = active.cancel_handle();
        let parent_cancel = ctx.cancel.clone();
        let watcher = tokio::spawn(async move {
            parent_cancel.cancelled().await;
            sub_cancel.cancel();
        });

        let (outcome, idle) = active.outcome().await;
        // shutdown 명시 호출 — ack + routing task join 보장. high-frequency 호출 시
        // 다음 execute 의 factory.build() 가 *이전 kernel actor 의 teardown* 와 race
        // 안 함. drop 만으로도 자연 종료되나 *명시 join* 이 lifecycle 정합.
        idle.shutdown().await;
        // parent cancel 안 됐으면 watcher 는 await 자리에서 abort 시 cleanly 종료.
        // parent cancel 됐으면 watcher 는 sub.cancel() 후 이미 자연 종료 — no-op.
        watcher.abort();

        Ok(SubAgentResult::new(
            outcome.extracted,
            stop_reason_kind(&outcome.run_outcome.stop_reason),
            outcome.run_outcome.stop_reason.is_hard(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use fug_kernel::EmptyLlm;
    use fug_loop::task::IdleTask;
    use fug_types::NoCustom;

    use super::*;

    struct DummyFactory;

    #[async_trait]
    impl SubAgentFactory<NoCustom> for DummyFactory {
        async fn build(&self) -> IdleTask<NoCustom> {
            IdleTask::<NoCustom>::builder()
                .llm(EmptyLlm)
                .build()
                .await
        }
    }

    #[rstest]
    fn new_carries_name_and_description_into_schema() {
        // arrange
        let tool =
            SubAgentTool::<NoCustom>::new("agent_x", "Test agent", Arc::new(DummyFactory));

        // act
        let schema = tool.schema();

        // assert — schema 가 default_schema(name, description) 와 정합.
        assert_eq!("agent_x", schema.name);
        assert_eq!("Test agent", schema.description);
        assert!(schema.input_schema.contains("\"prompt\""));
    }

    #[rstest]
    fn tool_name_returns_constructor_input() {
        // arrange
        let tool = SubAgentTool::<NoCustom>::new("a1", "d", Arc::new(DummyFactory));

        // act + assert
        assert_eq!("a1", Tool::name(&tool));
    }

    #[rstest]
    fn cancel_safety_is_requires_cleanup() {
        // arrange — sub-agent 의 commits drain + cleanup tool grace 자리.
        let tool = SubAgentTool::<NoCustom>::new("x", "d", Arc::new(DummyFactory));

        // act + assert
        assert_eq!(CancelSafety::RequiresCleanup, tool.cancel_safety());
    }

    #[rstest]
    #[tokio::test]
    async fn dummy_factory_build_returns_idle_task() {
        // arrange — SubAgentFactory::build 의 isolation 검증 (execute 경유 안 함).
        let factory = DummyFactory;

        // act — build 가 fresh IdleTask 반환 + shutdown.
        let idle = factory.build().await;

        // assert — IdleTask 가 shutdown 까지 정상 동작 (kernel actor invariant 통과).
        idle.shutdown().await;
    }
}
