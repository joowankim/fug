//! Turn-Stage tests 용 공통 fixture — `StageHarness<H, L>` + 기본 `MockClock` /
//! `NoopHooks` / `EmptyLlm`.
//!
//! ζ-5b 이전: 각 stage 파일의 `mod tests` 가 `MockClock` / `MockHooks` (혹은
//! `AllowHooks`) / `EmptyLlm` / `StageHarness` 를 *복사 반복* — 8+ 파일 × ~80
//! 줄 = ~600 줄 boilerplate. 본 모듈이 공통 추출하여 *fresh_exec_pair* /
//! *fresh_process_env* (FUG-13/14) 패턴 정합.
//!
//! # 사용 패턴
//!
//! - `StageHarness::new()` — `NoopHooks + EmptyLlm` 기본 (hooks/llm 호출 없는 stage)
//! - `StageHarness::with_hooks(h)` — hooks 커스텀 (예: `AllowHooks`, `StopAfterHooks`)
//! - `StageHarness::with_llm(l)` — llm 커스텀 (예: `MockLlm::scripted(...)`)
//! - `StageHarness::with_hooks_and_llm(h, l)` — 둘 다 커스텀 (통합 시나리오)
//!
//! `tools` / `config` / `cancel` 은 *pub field mutate* 로 갱신:
//!
//! ```rust,no_run
//! # use fug_kernel::testing::StageHarness;
//! # use fug_kernel::EchoTool;
//! let (mut harness, _events_rx, _commits_rx) = StageHarness::new();
//! harness.tools.register(EchoTool);
//! harness.cancel.cancel();   // pre-cancel 시뮬
//! ```

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use fug_types::{AgentEvent, AgentMessage, Committed, LlmMessage, LlmRequest, NoCustom};
use futures::stream::{self, BoxStream};
use tokio::sync::{broadcast, mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::clock::Clock;
use crate::config::KernelConfig;
use crate::hooks::{HookCtx, KernelHooks};
use crate::llm::{LlmClient, LlmError, LlmStreamEvent};
use crate::stage::StageCtx;
use crate::tool::ToolRegistry;
use crate::usage::TokenUsageState;

/// 결정적 `Clock` — `Instant::now()` 반환 (테스트에서 시점 비교만 필요한 경우).
///
/// 시간 조작은 `tokio::test(start_paused = true)` + `tokio::time::advance` 로
/// 별도 (Clock port 자체는 *trait method 만*).
pub struct MockClock;

impl Clock for MockClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// 기본 `KernelHooks<NoCustom>` — `convert_to_llm` 빈 Vec 반환, 나머지는
/// trait default impl (`transform_context` passthrough / `before_tool` None /
/// `after_tool` None / `should_stop` false).
///
/// hooks 호출이 *없는* stage 또는 *기본 동작만* 필요한 stage 의 default.
pub struct NoopHooks;

#[async_trait]
impl KernelHooks<NoCustom> for NoopHooks {
    async fn convert_to_llm(
        &self,
        _msgs: &[Committed<AgentMessage<NoCustom>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        Vec::new()
    }
}

/// 기본 `LlmClient` — 빈 stream 반환 (LLM 호출이 없는 stage 용).
///
/// LLM stream 시뮬은 `MockLlm::scripted(...)` 별도 사용 (B3 `stream_assistant`
/// + run_turn 통합).
pub struct EmptyLlm;

#[async_trait]
impl LlmClient for EmptyLlm {
    async fn stream<'a>(
        &'a self,
        _req: LlmRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        Box::pin(stream::empty())
    }
}

/// events broadcast receiver type alias — 외부 호출처 가독성.
pub type EventsRx = broadcast::Receiver<AgentEvent<NoCustom>>;

/// commits mpsc receiver type alias — 외부 호출처 가독성.
pub type CommitsRx = mpsc::Receiver<Committed<AgentMessage<NoCustom>>>;

/// Turn-Stage tests 의 공통 `StageCtx` 조립 fixture.
///
/// pub fields — `tools` / `cancel` / `config` 는 호출처가 자유 mutate (예:
/// `harness.tools.register(EchoTool)`, `harness.cancel.cancel()`, `harness.config
/// .hook_deadline = Duration::from_millis(50)`).
///
/// # Type parameters
///
/// - `H: KernelHooks<NoCustom>` — hooks impl (기본 `NoopHooks`).
/// - `L: LlmClient` — llm impl (기본 `EmptyLlm`).
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::testing::StageHarness;
/// # async fn flow() {
/// let (harness, _events_rx, _commits_rx) = StageHarness::new();
/// let ctx = harness.ctx();
/// // stage(state, &ctx) 호출 ...
/// # }
/// ```
pub struct StageHarness<H, L>
where
    H: KernelHooks<NoCustom>,
    L: LlmClient,
{
    /// abort 신호 — 테스트가 `harness.cancel.cancel()` 로 사전/중간 발동.
    pub cancel: CancellationToken,
    /// hooks impl — generic.
    pub hooks: H,
    /// clock — 모든 fixture 가 `MockClock` 공유.
    pub clock: MockClock,
    /// llm impl — generic.
    pub llm: L,
    /// tool registry — 호출처가 `.register(...)` 로 도구 등록.
    pub tools: ToolRegistry,
    /// kernel config — 호출처가 필드 mutate (e.g. `hook_deadline`).
    pub config: KernelConfig,
    /// events broadcast sender.
    pub events_tx: broadcast::Sender<AgentEvent<NoCustom>>,
    /// commits mpsc sender.
    pub commits_tx: mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    /// FUG-66 — actor와 ActiveHandle이 공유하는 token usage state. test에서도 동일 패턴.
    pub usage: Arc<RwLock<TokenUsageState>>,
}

impl StageHarness<NoopHooks, EmptyLlm> {
    /// 기본 fixture — `NoopHooks` + `EmptyLlm`.
    pub fn new() -> (Self, EventsRx, CommitsRx) {
        Self::build(NoopHooks, EmptyLlm)
    }

    /// tools 주입 + 기본 hooks/llm. B5 `tool_batch` tests 의 EchoTool 등록 패턴.
    pub fn with_tools(tools: ToolRegistry) -> (Self, EventsRx, CommitsRx) {
        let (mut harness, events_rx, commits_rx) = Self::build(NoopHooks, EmptyLlm);
        harness.tools = tools;
        (harness, events_rx, commits_rx)
    }
}

impl<H: KernelHooks<NoCustom>> StageHarness<H, EmptyLlm> {
    /// hooks 커스텀 + `EmptyLlm` 기본.
    pub fn with_hooks(hooks: H) -> (Self, EventsRx, CommitsRx) {
        Self::build(hooks, EmptyLlm)
    }
}

impl<L: LlmClient> StageHarness<NoopHooks, L> {
    /// `NoopHooks` 기본 + llm 커스텀 (예: `MockLlm::scripted(...)`).
    pub fn with_llm(llm: L) -> (Self, EventsRx, CommitsRx) {
        Self::build(NoopHooks, llm)
    }
}

impl<H: KernelHooks<NoCustom>, L: LlmClient> StageHarness<H, L> {
    /// hooks + llm 둘 다 커스텀 (통합 시나리오).
    pub fn with_hooks_and_llm(hooks: H, llm: L) -> (Self, EventsRx, CommitsRx) {
        Self::build(hooks, llm)
    }

    fn build(hooks: H, llm: L) -> (Self, EventsRx, CommitsRx) {
        let (events_tx, events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(64);
        let (commits_tx, commits_rx) = mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);
        (
            Self {
                cancel: CancellationToken::new(),
                hooks,
                clock: MockClock,
                llm,
                tools: ToolRegistry::new(),
                config: KernelConfig::new(),
                events_tx,
                commits_tx,
                usage: Arc::new(RwLock::new(TokenUsageState::default())),
            },
            events_rx,
            commits_rx,
        )
    }

    /// 본 harness 의 필드 reference 를 묶어 `StageCtx` 반환.
    /// stage fn 호출 시 `stage(&mut state, &harness.ctx())` 패턴.
    pub fn ctx(&self) -> StageCtx<'_, NoCustom> {
        StageCtx {
            cancel: &self.cancel,
            hooks: &self.hooks,
            clock: &self.clock,
            llm: &self.llm,
            tools: &self.tools,
            config: &self.config,
            events: &self.events_tx,
            commits: &self.commits_tx,
            usage: &self.usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stage_harness_new_uses_noop_hooks_and_empty_llm_defaults() {
        // arrange + act — default 생성자.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();

        // assert — ctx 조립 가능 + 모든 필드 기본 상태.
        let ctx = harness.ctx();
        assert!(!ctx.cancel.is_cancelled());
        assert!(ctx.tools.is_empty());
    }

    #[tokio::test]
    async fn stage_harness_with_hooks_replaces_default_noop() {
        // arrange — AllowHooks 정도의 custom impl 시뮬.
        struct AllowHooks;
        #[async_trait]
        impl KernelHooks<NoCustom> for AllowHooks {
            async fn convert_to_llm(
                &self,
                _msgs: &[Committed<AgentMessage<NoCustom>>],
                _ctx: &HookCtx<'_>,
            ) -> Vec<LlmMessage> {
                vec![LlmMessage::User {
                    content: "stub".into(),
                }]
            }
        }

        // act
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);

        // assert — hooks 가 override 된 동작 (User stub 1).
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);
        let msgs: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();
        let result = harness.hooks.convert_to_llm(&msgs, &hook_ctx).await;
        assert_eq!(1, result.len());
    }
}
