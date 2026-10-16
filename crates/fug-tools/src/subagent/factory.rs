//! `SubAgentFactory<C>` async trait — *fresh `IdleTask<C>` 생성* 책임.
//!
//! [`crate::SubAgentTool`] 의 `execute` 가 *매 호출* `factory.build().await` 로
//! fresh sub-agent kernel 인스턴스 spawn. user 가 자기 sub-agent template (LLM /
//! tools / system_prompt / extractor / persister) 을 *자기 struct field* 로
//! 보유하고 build 안에서 `IdleTask::builder()...` 조립.

use async_trait::async_trait;

use fug_loop::task::IdleTask;
use fug_types::CustomMsg;

/// sub-agent template 의 *fresh instance 생성* 인터페이스.
///
/// # 책임
///
/// `build(&self) -> IdleTask<C>` 1 method. [`fug_loop::task::IdleTask`] 는
/// non-Clone (mpsc sender / cancel token / routing task JoinHandle 보유) 이라
/// reuse 불가 — 두 번째 `start_with_text` 호출은 *use after move* 컴파일 에러
/// (typestate 강제). 따라서 매 호출 fresh kernel actor 가 자연 강제됨.
///
/// # 재귀 spawn 패턴
///
/// 재귀 sub-agent tree = *factory 가 자기 IdleTask 의 `TaskToolRegistry` 에 또
/// 다른 [`crate::SubAgentTool`] 등록* 으로 자연 표현 (별 메커니즘 0). 무한 재귀
/// 방지는 Application 책임 (depth limit / prompt budget / total turn count 등).
///
/// # 예시
///
/// ```rust,no_run
/// use std::sync::Arc;
/// use async_trait::async_trait;
///
/// use fug_kernel::EmptyLlm;
/// use fug_tools::subagent::SubAgentFactory;
/// use fug_loop::task::IdleTask;
/// use fug_types::NoCustom;
///
/// struct SearchAgentFactory;
///
/// #[async_trait]
/// impl SubAgentFactory<NoCustom> for SearchAgentFactory {
///     async fn build(&self) -> IdleTask<NoCustom> {
///         IdleTask::<NoCustom>::builder()
///             .llm(EmptyLlm)
///             .system_prompt("You are a search sub-agent.")
///             .build()
///             .await
///     }
/// }
///
/// let _factory: Arc<dyn SubAgentFactory<NoCustom>> = Arc::new(SearchAgentFactory);
/// ```
#[async_trait]
pub trait SubAgentFactory<C: CustomMsg>: Send + Sync + 'static {
    /// fresh `IdleTask<C>` 1개 생성. parent [`crate::SubAgentTool`] 의 매 호출
    /// 마다 호출됨.
    async fn build(&self) -> IdleTask<C>;
}
