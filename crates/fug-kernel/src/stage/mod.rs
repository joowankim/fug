//! Stage pipeline 인프라 — `StageItem`, `StageResult`, `StageCtx` + `drive_stage` helper.
//!
//! Turn-Stage 가 yield 하는 평탄 3-variant + ROP `Result<(), Stop>` + actor 가
//! stage 에 넘기는 8 필드 reference 묶음. ζ-4 부터 `drive_stage` helper 와
//! Turn-Stage 본체 (`turn::stream_assistant`) 가 채워진다.
//!
//! # Turn-Stage 작성 표준 (ζ-4 stream_assistant prototype 검증)
//!
//! ζ-5b 의 나머지 8 Turn-Stage (B1, B2, B4~B9) 는 본 표준 4 항목을 *복사 적용*
//! 한다. 변형이 필요한 경우 *반드시 doc 으로 사유 명시*.
//!
//! ## 1. 시그니처 표준
//!
//! ```text
//! pub fn turn_stage_xx<'a, C: CustomMsg>(
//!     state: &'a mut RunState<C>,
//!     ctx: &'a StageCtx<'a, C>,
//! ) -> BoxStream<'a, StageItem<C>>
//! ```
//!
//! 추가 인자 도입 *금지* — stage 사이 데이터 핸드오프는 *state 경유* (예:
//! `state.pending_llm_request`, `state.current_tool_calls`). `run_turn` 합성이
//! 모든 stage 를 균일하게 `drive_stage(stage_x(state, ctx), ..)` 로 호출 가능
//! 해야 한다.
//!
//! ## 2. lifetime + cross-yield borrow 회피
//!
//! `state` 의 mut field 는 `Box::pin(async_stream::stream! { .. })` *진입 전*
//! 에 `Option::take()` / `mem::replace` 로 *바깥* 으로 빼낸다. generator state
//! machine 안에서 yield 사이에 `state.*` 를 borrow 하면 self-borrow 충돌 →
//! 컴파일 에러. 표준 패턴:
//!
//! ```text
//! let req = state.pending_llm_request.take();   // 진입 전 owned 추출
//! Box::pin(stream! {
//!     let Some(req) = req else { yield StageItem::Stop(...); return; };
//!     // req 만 다룸 — state.* borrow 0
//! })
//! ```
//!
//! ## 3. cancel 체크 위치
//!
//! event loop *매 iteration* (yield 직전) 에 `ctx.cancel.is_cancelled()` 폴링.
//! `tokio::select!` 결합은 `async_stream::stream!` macro 와 *generator state
//! machine 중첩* 으로 디버그 어려움 → 폴링 채택.
//!
//! ```text
//! while let Some(item) = upstream.next().await {
//!     if ctx.cancel.is_cancelled() {
//!         yield StageItem::Stop(Stop::ExternalAbort);
//!         return;
//!     }
//!     // ... item 처리
//! }
//! ```
//!
//! ## 4. errors-as-data
//!
//! 외부 결함 (LLM stream error / hook timeout / tool error) 은 *Stop variant
//! 또는 ToolResult is_error* 로 데이터화. panic *금지* — *프로그래머 오류* 만
//! 예외 (예: `drive_stage` 의 commits send 실패 = driver contract 위반).
//!
//! ## 5. 가독성 — handler 분리 패턴 (복잡 stage 권장)
//!
//! 분기 수가 많은 stage (5+ event variant 처리) 는 *제어 흐름 골격* 과 *분기
//! 의미* 를 분리. handler 는 pure sync 라 *동기 `#[test]`* 만으로 분기 단위
//! 테스트 가능 — TDD cycle 피드백 ↓↓. 두 prototype:
//!
//! - **B3 `turn::stream_assistant`**: `StreamAssistantState` + `StepOutcome`
//!   handler 패턴 — LLM stream event 5 variant 의 분기 의미를 sync handler 가
//!   책임. ζ-4 prototype.
//! - **B5 `turn::tool_batch`**: `BatchHandler` (sync) + `execute_sequential` /
//!   `execute_parallel` (async helper) 패턴 — *async 호출 분배는 helper*, *event
//!   생성 + accumulator + finalize 는 handler*. ζ-5b 확장 (디자인 결정 13).
//!
//! # Turn-Stage vs Tool-Stage
//!
//! `stage::tool` (Level C) 는 *위 5 항목과 의도적으로 다르다*. Tool-Stage 는
//! B5 `tool_batch` 내부 helper 라 *stream 반환 0*, *Stop 발사 0*, *typestate
//! transition 메서드* 가 자기 순서를 강제. 자세한 표준은 `stage::tool` 모듈 doc.

pub mod run;
pub mod tool;
pub mod turn;

use std::sync::Arc;

use fug_types::{AgentEvent, AgentMessage, Committed, CustomMsg, Stop};
use futures::stream::{BoxStream, StreamExt};
use tokio::sync::{broadcast, mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::clock::Clock;
use crate::config::KernelConfig;
use crate::hooks::KernelHooks;
use crate::llm::LlmClient;
use crate::tool::ToolRegistry;
use crate::usage::TokenUsageState;

/// Turn-Stage 가 stream 으로 yield 하는 항목 — 평탄 3-variant.
///
/// kernel routing 이 match 로 채널 분배:
/// - `Event` → events broadcast
/// - `Commit` → commits mpsc (driver 가 MessageEnd 이벤트 derive)
/// - `Stop(s)` → `drive_stage` 가 `Err(s)` 반환 → ROP `?` short-circuit
///
/// 평탄 enum + `Stop` 명시 도입 — `Done(ControlFlow<Stop, ()>)` 중첩 폐기 사유는
/// 05-types.md 참조 (stable Rust 의 `?` operator 호환 + ROP 합성 가독성).
///
/// # 예시
///
/// ```rust,no_run
/// use fug_kernel::StageItem;
/// use fug_types::{NoCustom, Stop};
///
/// fn classify(item: &StageItem<NoCustom>) -> &'static str {
///     match item {
///         StageItem::Event(_) => "event",
///         StageItem::Commit(_) => "commit",
///         StageItem::Stop(_) => "stop",
///     }
/// }
/// ```
#[derive(Debug, Clone)]
pub enum StageItem<C: CustomMsg> {
    /// events broadcast 로 라우팅.
    Event(AgentEvent<C>),
    /// commits mpsc 로 라우팅 (driver 가 MessageEnd 이벤트 derive).
    Commit(Committed<AgentMessage<C>>),
    /// 종료 신호 — `drive_stage` 가 `Err` 로 변환.
    Stop(Stop),
}

/// stage pipeline 결과. `Err` 은 *실패* 가 아닌 *루프 종료 신호* (ROP secondary
/// track).
///
/// `Ok(())` → 다음 stage 로. `Err(Stop)` → 종료 신호 (Hard/Soft 는 `Stop::
/// is_hard()` 로 분기, A3 inline 처리).
pub type StageResult = Result<(), Stop>;

/// Turn-Stage 호출 시 전달되는 *공용 컨텍스트* — 8 필드 reference 묶음.
///
/// `'a` 는 kernel actor task 의 수명 — actor 가 단일 task 라 모든 reference
/// 가 하나의 lifetime 으로 묶임 (05-types.md "왜 단일 lifetime").
///
/// ctx 자체 immutable, 모든 필드 reference 라 cheap. stage 가 mutate 하는
/// 상태는 `RunState<C>` 가 *별도* 인자로 전달 (`&mut RunState<C>`).
///
/// # 필드 (03-channels.md 6 채널 + port trait 4 + config)
///
/// - `cancel`: abort 신호 (commands 와 분리된 경로).
/// - `hooks` / `clock` / `llm` / `tools`: port trait reference.
/// - `config`: runtime tuning.
/// - `events` / `commits`: kernel actor 가 송신하는 채널의 sender 측.
pub struct StageCtx<'a, C: CustomMsg> {
    /// abort 신호.
    pub cancel: &'a CancellationToken,
    /// driver 가 구현한 결정점 callback.
    pub hooks: &'a dyn KernelHooks<C>,
    /// wall-clock (event timestamp 등).
    pub clock: &'a dyn Clock,
    /// LLM port.
    pub llm: &'a dyn LlmClient,
    /// tool registry.
    pub tools: &'a ToolRegistry,
    /// runtime tuning.
    pub config: &'a KernelConfig,
    /// events broadcast sender.
    pub events: &'a broadcast::Sender<AgentEvent<C>>,
    /// commits mpsc sender.
    pub commits: &'a mpsc::Sender<Committed<AgentMessage<C>>>,
    /// FUG-66 — kernel actor가 보유하는 token usage state. stream_assistant의 Done arm이
    /// LLM 응답의 usage를 record하고, ActiveHandle / HookCtx가 동일 Arc로 조회한다.
    pub usage: &'a Arc<RwLock<TokenUsageState>>,
}

/// Turn-Stage 의 `BoxStream<StageItem<C>>` 를 채널에 라우팅하며 `StageResult` 로
/// 합성하는 helper. `?` operator 로 `run_turn` 의 ROP 합성에 사용 (ζ-5b 진입).
///
/// 04-stages.md "drive_stage" 의 본체.
///
/// # 분기 의미
///
/// - `StageItem::Event(e)` → `events.send(e)` (broadcast lossy — 구독자 0 명 /
///   lagging 시 send 실패는 *정상*, drop).
/// - `StageItem::Commit(c)` → `commits.send(c).await.expect(...)` (mpsc lossless —
///   receiver drop 은 *프로그래머 오류*: ActiveHandle 가 살아있는 동안 receiver 도
///   살아있어야 함. ground-truth § 6 "panic 은 프로그래머 오류 외엔 사용 금지" 의
///   *예외 사례* 로 허용).
/// - `StageItem::Stop(s)` → `Err(s)` 단락 short-circuit. stream 후속 item 무시.
/// - stream 자연 종료 → `Ok(())` Continue.
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, StageItem};
/// # use fug_types::{AgentEvent, AgentMessage, Committed, NoCustom};
/// # use futures::stream::{self, BoxStream};
/// # use tokio::sync::{broadcast, mpsc};
/// async fn flow() {
///     let stage: BoxStream<'_, StageItem<NoCustom>> = Box::pin(stream::iter(vec![
///         StageItem::Event(AgentEvent::AgentStart),
///     ]));
///     let (events_tx, _) = broadcast::channel::<AgentEvent<NoCustom>>(8);
///     let (commits_tx, _) = mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);
///     let _result = drive_stage(stage, &events_tx, &commits_tx).await;
/// }
/// ```
pub async fn drive_stage<'a, C: CustomMsg>(
    mut stream: BoxStream<'a, StageItem<C>>,
    events: &broadcast::Sender<AgentEvent<C>>,
    commits: &mpsc::Sender<Committed<AgentMessage<C>>>,
) -> StageResult {
    while let Some(item) = stream.next().await {
        match item {
            StageItem::Event(e) => {
                let _ = events.send(e);
            }
            StageItem::Commit(c) => {
                commits
                    .send(c)
                    .await
                    .expect("commits receiver dropped during stage drive");
            }
            StageItem::Stop(s) => return Err(s),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use async_trait::async_trait;
    use futures::stream::{self, BoxStream};
    use rstest::rstest;
    use tokio::sync::{broadcast, mpsc};
    use tokio_util::sync::CancellationToken;

    use fug_types::{
        AgentEvent, AgentMessage, Committed, LlmMessage, LlmRequest, NoCustom, Partial, Stop,
    };

    use crate::clock::Clock;
    use crate::config::KernelConfig;
    use crate::hooks::{HookCtx, KernelHooks};
    use crate::llm::{LlmClient, LlmError, LlmStreamEvent};
    use crate::tool::ToolRegistry;

    use super::*;

    #[rstest]
    fn stage_item_event_pattern_matches() {
        // arrange
        let item: StageItem<NoCustom> = StageItem::Event(AgentEvent::AgentEnd);

        // act + assert
        assert!(matches!(item, StageItem::Event(_)));
    }

    #[rstest]
    fn stage_item_commit_pattern_matches() {
        // arrange
        let msg = Partial(AgentMessage::User("hi".into())).commit();
        let item: StageItem<NoCustom> = StageItem::Commit(msg);

        // act + assert
        assert!(matches!(item, StageItem::Commit(_)));
    }

    #[rstest]
    fn stage_item_stop_pattern_matches() {
        // arrange
        let item: StageItem<NoCustom> = StageItem::Stop(Stop::NoToolCalls);

        // act + assert
        assert!(matches!(item, StageItem::Stop(Stop::NoToolCalls)));
    }

    #[rstest]
    fn stage_result_ok_continues_pipeline() {
        // arrange
        let r: StageResult = Ok(());

        // act + assert
        assert!(r.is_ok());
    }

    #[rstest]
    fn stage_result_err_carries_stop() {
        // arrange
        let r: StageResult = Err(Stop::ExternalAbort);

        // act + assert
        assert!(matches!(r, Err(Stop::ExternalAbort)));
    }

    // StageCtx 8 필드 조립 회귀 — 단순 instantiation 컴파일 확인.

    struct MockClock;
    impl Clock for MockClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
    }

    struct MockHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for MockHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
    }

    struct MockLlm;
    #[async_trait]
    impl LlmClient for MockLlm {
        async fn stream<'a>(
            &'a self,
            _req: LlmRequest,
            _cancel: &'a CancellationToken,
        ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
            Box::pin(stream::empty())
        }
    }

    #[rstest]
    fn stage_ctx_assembles_all_eight_fields() {
        // arrange
        let cancel = CancellationToken::new();
        let hooks = MockHooks;
        let clock = MockClock;
        let llm = MockLlm;
        let tools = ToolRegistry::new();
        let config = KernelConfig::new();
        let (events_tx, _events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(8);
        let (commits_tx, _commits_rx) =
            mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);
        let usage = std::sync::Arc::new(tokio::sync::RwLock::new(
            crate::usage::TokenUsageState::default(),
        ));

        // act
        let ctx = StageCtx::<NoCustom> {
            cancel: &cancel,
            hooks: &hooks,
            clock: &clock,
            llm: &llm,
            tools: &tools,
            config: &config,
            events: &events_tx,
            commits: &commits_tx,
            usage: &usage,
        };

        // assert — 조립 + 단순 접근 회귀
        assert!(!ctx.cancel.is_cancelled());
        assert!(ctx.tools.is_empty());
        assert_eq!(config.llm_deadline, ctx.config.llm_deadline);
    }

    #[tokio::test]
    async fn drive_stage_routes_event_to_broadcast() {
        // arrange — stream 이 단일 Event 만 yield 한 뒤 자연 종료.
        let stage = Box::pin(stream::iter(vec![StageItem::<NoCustom>::Event(
            AgentEvent::AgentStart,
        )]));
        let (events_tx, mut events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(8);
        let (commits_tx, _commits_rx) =
            mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);

        // act
        let result = drive_stage(stage, &events_tx, &commits_tx).await;

        // assert — 자연 종료 = Continue. 동일 event 가 broadcast 수신측에 도달.
        assert!(matches!(result, Ok(())));
        let received = events_rx.recv().await.expect("event must arrive");
        assert!(matches!(received, AgentEvent::AgentStart));
    }

    #[tokio::test]
    async fn drive_stage_routes_commit_to_mpsc() {
        // arrange — stream 이 단일 Commit 만 yield.
        let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let stage = Box::pin(stream::iter(vec![StageItem::Commit(committed.clone())]));
        let (events_tx, _events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(8);
        let (commits_tx, mut commits_rx) =
            mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);

        // act
        let result = drive_stage(stage, &events_tx, &commits_tx).await;
        let received = commits_rx.recv().await.expect("commit must arrive");

        // assert — Commit 이 mpsc 로 라우팅 + 자연 종료 Ok(()).
        assert!(matches!(result, Ok(())));
        assert_eq!(committed.get(), received.get());
    }

    #[tokio::test]
    async fn drive_stage_short_circuits_on_stop_and_skips_subsequent() {
        // arrange — Stop 다음의 후속 Event 는 *처리 안 함*.
        let stage = Box::pin(stream::iter(vec![
            StageItem::<NoCustom>::Stop(Stop::ExternalAbort),
            StageItem::<NoCustom>::Event(AgentEvent::AgentEnd),
        ]));
        let (events_tx, mut events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(8);
        let (commits_tx, _commits_rx) =
            mpsc::channel::<Committed<AgentMessage<NoCustom>>>(8);

        // act
        let result = drive_stage(stage, &events_tx, &commits_tx).await;

        // assert — Stop short-circuit → Err(Stop). 후속 AgentEnd 는 broadcast 미도달.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(events_rx.try_recv().is_err());
    }
}
