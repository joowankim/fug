//! `KernelActor` 통합 테스트 fixture — `ActorHarness::spawn(hooks, llm)` 가 actor
//! task + 모든 채널 끝점 + cancel + ready signal 송신 묶음 반환.
//!
//! `StageHarness` (FUG-16) 와 *parallel 구조*. driver 직접 spawn boilerplate 추출.
//!
//! # 사용 패턴
//!
//! ```rust,no_run
//! # use fug_kernel::{ActorHarness, KernelCommand, NoopHooks, EmptyLlm};
//! # async fn flow() {
//! let mut harness = ActorHarness::spawn(NoopHooks, EmptyLlm);
//! harness.ready_tx.send(()).expect("ready signal");
//! harness
//!     .commands_tx
//!     .send(KernelCommand::Start { prompts: Vec::new() })
//!     .await
//!     .expect("send Start");
//! let _outcome = harness.outcomes_rx.recv().await;
//! # }
//! ```

use fug_types::{AgentEvent, AgentMessage, Committed, NoCustom};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::actor::{KernelActor, KernelActorChannels};
use crate::command::KernelCommand;
use crate::config::KernelConfig;
use crate::hooks::KernelHooks;
use crate::llm::LlmClient;
use crate::state::RunOutcome;
use crate::testing::MockClock;
use crate::tool::ToolRegistry;

/// KernelActor 통합 테스트의 driver 측 끝점 묶음.
///
/// `MockClock` 사용 — 시간 의존 시뮬은 stage 단위 회귀에서 처리.
pub struct ActorHarness {
    /// commands mpsc sender — driver 가 명령 송신.
    pub commands_tx: mpsc::Sender<KernelCommand<NoCustom>>,
    /// events broadcast receiver — 관찰자 시점.
    pub events_rx: broadcast::Receiver<AgentEvent<NoCustom>>,
    /// commits mpsc receiver — 영속화 시점.
    pub commits_rx: mpsc::Receiver<Committed<AgentMessage<NoCustom>>>,
    /// outcomes mpsc receiver — run 종료 시점.
    pub outcomes_rx: mpsc::Receiver<RunOutcome<NoCustom>>,
    /// abort token.
    pub cancel: CancellationToken,
    /// ready signal sender — `ready_tx.send(())` 호출 후 actor 가 명령 처리 진입.
    pub ready_tx: oneshot::Sender<()>,
    /// actor task JoinHandle — `join.await` 로 actor 종료 확인.
    pub join: JoinHandle<()>,
}

impl ActorHarness {
    /// 기본 fixture — empty `ToolRegistry` + 인자로 받은 `hooks` / `llm`.
    pub fn spawn<H, L>(hooks: H, llm: L) -> Self
    where
        H: KernelHooks<NoCustom> + Send + 'static,
        L: LlmClient + Send + 'static,
    {
        Self::spawn_with_tools(hooks, llm, ToolRegistry::new())
    }

    /// tools 주입 fixture — B5 가 EchoTool 등록한 시나리오용.
    pub fn spawn_with_tools<H, L>(hooks: H, llm: L, tools: ToolRegistry) -> Self
    where
        H: KernelHooks<NoCustom> + Send + 'static,
        L: LlmClient + Send + 'static,
    {
        let (commands_tx, commands_rx) = mpsc::channel::<KernelCommand<NoCustom>>(64);
        let (events_tx, events_rx) = broadcast::channel::<AgentEvent<NoCustom>>(64);
        let (commits_tx, commits_rx) = mpsc::channel::<Committed<AgentMessage<NoCustom>>>(64);
        let (outcomes_tx, outcomes_rx) = mpsc::channel::<RunOutcome<NoCustom>>(8);
        let (ready_tx, ready_signal_rx) = oneshot::channel::<()>();
        let cancel = CancellationToken::new();
        let actor = KernelActor::new(
            KernelConfig::new(),
            hooks,
            llm,
            MockClock,
            tools,
            KernelActorChannels {
                commands_rx,
                events_tx,
                commits_tx,
                outcomes_tx,
                cancel: cancel.clone(),
                ready_signal_rx,
                usage: crate::testing::fresh_usage_arc(),
                initial_transcript: Vec::new(),
            },
        );
        let join = tokio::spawn(actor.run());
        Self {
            commands_tx,
            events_rx,
            commits_rx,
            outcomes_rx,
            cancel,
            ready_tx,
            join,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fug_types::Stop;

    use crate::testing::{EmptyLlm, NoopHooks};
    use crate::KernelCommand;

    use super::*;

    #[tokio::test]
    async fn actor_harness_spawn_returns_all_receivers_and_command_sender() {
        // arrange + act
        let harness = ActorHarness::spawn(NoopHooks, EmptyLlm);

        // assert — 모든 필드 instantiation 회귀.
        assert!(!harness.cancel.is_cancelled());
        assert_eq!(64, harness.commands_tx.max_capacity());

        // cleanup — ready signal 송신 + commands_tx drop → actor 가 None recv →
        // 자연 종료. signal 미송신 시 actor 가 ready_signal_rx 에서 영원 block.
        harness.ready_tx.send(()).expect("ready signal");
        drop(harness.commands_tx);
        let _ = harness.join.await;
    }

    #[tokio::test]
    async fn actor_harness_command_start_yields_outcome_via_outcomes_rx() {
        // arrange
        let mut harness = ActorHarness::spawn(NoopHooks, EmptyLlm);
        harness.ready_tx.send(()).expect("ready signal");

        // act
        harness
            .commands_tx
            .send(KernelCommand::Start {
                prompts: Vec::new(),
            })
            .await
            .expect("send Start");

        // assert — outcome 도달.
        let outcome = tokio::time::timeout(Duration::from_secs(1), harness.outcomes_rx.recv())
            .await
            .expect("outcome timeout")
            .expect("outcome Some");
        // EmptyLlm + 빈 prompts → StreamError 또는 NoToolCalls — *outcome 도달*
        // 회귀가 핵심.
        assert!(matches!(
            outcome.stop_reason,
            Stop::StreamError { .. } | Stop::NoToolCalls
        ));

        drop(harness.commands_tx);
        let _ = harness.join.await;
    }
}
