//! `KernelActor` — kernel 의 *유일한 actor task*. commands 진입 → run_a_pipeline
//! 합성 → outcomes 종료.
//!
//! design ref: `docs/concept/02-architecture.md § kernel` + `docs/concept/03-channels.md § A/B/C-1/C-2`.
//!
//! # 책임
//!
//! - ready barrier 통과 후 commands mpsc 수신.
//! - `Start { prompts }` / `Resume` → `run_a_pipeline` 진입 + outcome 송신.
//! - idle 명령 (`Steer` / `FollowUp` / `UpdateConfig`) 처리.
//! - `Shutdown` (Graceful / Immediate) 분기.
//! - cancel token 발동 시 자연 종료 (run_a_pipeline 의 stage 가 cancel polling).
//!
//! # 비 책임
//!
//! - mid-run 발생한 Steer / FollowUp / UpdateConfig 의 *진정 turn-boundary 적용* —
//!   디자인 결정 5 (deferred to 후속 task). 본 task 시점 *drop*.
//! - retry / compaction / per-tool override — floor 2+ 책임.

use std::sync::Arc;

use fug_types::{AgentEvent, AgentMessage, Committed, CustomMsg};
use tokio::sync::{broadcast, mpsc, oneshot, RwLock};
use tokio_util::sync::CancellationToken;

use crate::clock::Clock;
use crate::command::{ConfigPatch, KernelCommand, ShutdownKind};
use crate::config::KernelConfig;
use crate::hooks::KernelHooks;
use crate::llm::LlmClient;
use crate::stage::run::run_a_pipeline;
use crate::stage::StageCtx;
use crate::state::{Mailbox, RunOutcome, RunState};
use crate::tool::ToolRegistry;
use crate::usage::TokenUsageState;

/// kernel 의 *유일한 actor task*. driver 는 `KernelHandle::builder().spawn()` 으로
/// `tokio::spawn(actor.run())` 실행.
///
/// # Type parameters
///
/// - `C: CustomMsg` — driver 가 정의한 custom message type.
/// - `H: KernelHooks<C> + Send + 'static` — hook impl (driver provides).
/// - `L: LlmClient + Send + 'static` — LLM port impl (driver provides).
/// - `K: Clock + Send + 'static` — clock port impl (driver provides).
///
/// `+ Send + 'static` 은 `tokio::spawn` 의 요구.
///
/// # Required practices
///
/// - 본 struct 의 `run(self)` 은 *self 소비* — 한 actor 인스턴스가 한 task.
/// - 모든 await point 에서 *cancel 분기 가능* — `tokio::select!` 외 *명시 cancel
///   polling* 은 stage 내부 책임 (cross-yield borrow 회피 패턴).
/// - actor 가 panic 하면 *driver 가 outcomes/events 수신 끊김* — driver 가
///   `JoinHandle` 보유 후 join error 감지 책임. 본 actor 는 panic 0 가정.
pub struct KernelActor<C: CustomMsg, H, L, K>
where
    H: KernelHooks<C> + Send + 'static,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
{
    config: KernelConfig,
    cancel: CancellationToken,
    commands_rx: mpsc::Receiver<KernelCommand<C>>,
    events_tx: broadcast::Sender<AgentEvent<C>>,
    commits_tx: mpsc::Sender<Committed<AgentMessage<C>>>,
    outcomes_tx: mpsc::Sender<RunOutcome<C>>,
    ready_signal_rx: oneshot::Receiver<()>,
    hooks: H,
    llm: L,
    clock: K,
    tools: ToolRegistry,
    state: RunState<C>,
    /// FUG-66 — 마지막 turn의 token usage 추적. stream_assistant의 Done arm에서 갱신.
    usage: Arc<RwLock<TokenUsageState>>,
}

/// `KernelActor` 생성에 필요한 channel + cancel + ready signal 묶음 — *11 args
/// 폭발* 회피용 wiring struct.
///
/// driver 가 직접 조립하는 경우는 *test-only* — production 은 `KernelHandle::
/// builder().spawn()` 이 본 struct 를 *내부* 에서 채운 후 actor 에게 전달.
///
/// `#[non_exhaustive]` *부착 안 함* — 본 struct 는 *wiring* 이라 외부 (테스트,
/// builder 내부) 가 *모든 필드 명시* struct literal 사용. 후속 필드 추가는 *큰
/// 디자인 변경* 이라 컴파일러가 호출측 갱신을 잡아주는 게 더 안전.
pub struct KernelActorChannels<C: CustomMsg> {
    /// commands mpsc receiver (driver → kernel).
    pub commands_rx: mpsc::Receiver<KernelCommand<C>>,
    /// events broadcast sender (kernel → 관찰자).
    pub events_tx: broadcast::Sender<AgentEvent<C>>,
    /// commits mpsc sender (kernel → driver, 영속화용).
    pub commits_tx: mpsc::Sender<Committed<AgentMessage<C>>>,
    /// outcomes mpsc sender (kernel → driver, run 당 1).
    pub outcomes_tx: mpsc::Sender<RunOutcome<C>>,
    /// abort token (driver / kernel 공유).
    pub cancel: CancellationToken,
    /// ReadyHandle::ready() 가 송신하는 *런타임 barrier signal*.
    pub ready_signal_rx: oneshot::Receiver<()>,
    /// FUG-66 — actor와 ActiveHandle / HookCtx가 공유하는 token usage state.
    /// wiring 자리에 합류해 `KernelActor::new` 의 파라미터 폭발을 회피.
    pub usage: Arc<RwLock<TokenUsageState>>,
    /// FUG-93 — *file-backed resume* path 의 spawn-time *transcript preload*.
    /// 일반 spawn 자리는 `Vec::new()` (빈 자리) — `RunState::new()` 동등 흐름.
    /// `--resume <id>` 자리는 디스크 jsonl 의 로드 결과를 `IdleChatBuilder.
    /// preload_transcript(...)` 가 전달 → actor `state.transcript` 사전 주입 →
    /// `KernelCommand::Resume` 의 `setup` 자리 `transcript.last()` 검증 PASS path.
    pub initial_transcript: Vec<Committed<AgentMessage<C>>>,
}

impl<C: CustomMsg, H, L, K> KernelActor<C, H, L, K>
where
    H: KernelHooks<C> + Send + 'static,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
{
    /// `KernelActor` 인스턴스 조립. production 호출 경로는 `HandleBuilder::spawn()`
    /// 내부 — 외부 직접 호출은 통합 테스트의 `ActorHarness` 뿐.
    pub fn new(
        config: KernelConfig,
        hooks: H,
        llm: L,
        clock: K,
        tools: ToolRegistry,
        channels: KernelActorChannels<C>,
    ) -> Self {
        Self {
            config,
            cancel: channels.cancel,
            commands_rx: channels.commands_rx,
            events_tx: channels.events_tx,
            commits_tx: channels.commits_tx,
            outcomes_tx: channels.outcomes_tx,
            ready_signal_rx: channels.ready_signal_rx,
            hooks,
            llm,
            clock,
            tools,
            state: RunState::with_transcript(channels.initial_transcript),
            usage: channels.usage,
        }
    }

    /// actor task entry point. `tokio::spawn(actor.run())` 형태.
    ///
    /// # Flow
    ///
    /// 1. ready barrier — `ready_signal_rx.await`. signal 미수신 (driver dropped)
    ///    → 즉시 종료.
    /// 2. main loop: `tokio::select!` (cancel branch + commands_rx branch).
    /// 3. command dispatch — Start/Resume → pipeline (`run_pipeline_with_mid_run_shutdown`),
    ///    idle 명령 → `dispatch_idle_command`. break 'main 시 종료.
    pub async fn run(self) {
        // destructure — partial move 회피 (self 의 ready_signal_rx.await 이 self 부분
        // move 유발). 각 필드 명시 ownership 으로 main loop 내 disjoint borrow 가능.
        let Self {
            mut config, cancel, mut commands_rx, events_tx, commits_tx,
            outcomes_tx, ready_signal_rx, hooks, llm, clock, tools, mut state, usage,
        } = self;

        if ready_signal_rx.await.is_err() {
            return;
        }

        'main: loop {
            let cmd = tokio::select! {
                biased;
                _ = cancel.cancelled() => break 'main,
                cmd = commands_rx.recv() => match cmd {
                    None => break 'main,
                    Some(c) => c,
                }
            };

            match cmd {
                KernelCommand::Start { .. } | KernelCommand::Resume => {
                    let ctx = StageCtx {
                        cancel: &cancel, hooks: &hooks, clock: &clock, llm: &llm,
                        tools: &tools, config: &config,
                        events: &events_tx, commits: &commits_tx,
                        usage: &usage,
                    };
                    let outcome =
                        run_pipeline_with_mid_run_shutdown(cmd, &mut state, &ctx, &mut commands_rx)
                            .await;
                    let _ = outcomes_tx.send(outcome).await;
                }
                other => {
                    if dispatch_idle_command(other, &cancel, &mut config, &mut state) {
                        break 'main;
                    }
                }
            }
        }
    }
}

/// Start/Resume pipeline + mid-run command polling.
///
/// pipeline 실행 중 도착하는 명령 처리:
/// - `Shutdown::Immediate` → cancel 발동 + ack 송신 (pipeline 은 stage cancel
///   polling 으로 자연 종료).
/// - `Shutdown::Graceful` → ack 송신 (cancel 미발동, pipeline 정상 진행).
/// - `Steer { message }` → `state.steering_queue` mailbox 에 push. 다음 turn 의
///   B9 `pull_steering` 이 drain → pending → B1 commit (ζ-5d).
/// - `FollowUp { message }` → `state.follow_up_queue` mailbox 에 push. 현 run 의
///   Soft Stop 후 A3 inline 이 drain → pending → A2 재진입 (ζ-5d).
/// - `UpdateConfig` / `Start` / `Resume` / `None` → *drop* (UpdateConfig 는 *현
///   run 종료 후 idle dispatch 에서 적용*, Start/Resume 은 single-flight 의미).
async fn run_pipeline_with_mid_run_shutdown<'a, C: CustomMsg>(
    cmd: KernelCommand<C>,
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    commands_rx: &'a mut mpsc::Receiver<KernelCommand<C>>,
) -> RunOutcome<C> {
    // pipeline 진입 전 mailbox Arc clone — pipeline 이 state 를 borrow 중이라도
    // KernelActor 의 mid-run dispatch 가 *동일 Arc* 에 lock + push 가능.
    let steering_mailbox = state.steering_queue.clone();
    let follow_up_mailbox = state.follow_up_queue.clone();
    let pipeline = run_a_pipeline(state, ctx, cmd);
    tokio::pin!(pipeline);
    loop {
        tokio::select! {
            biased;
            outcome = &mut pipeline => return outcome,
            mid_cmd = commands_rx.recv() => handle_mid_run_command(
                mid_cmd, ctx.cancel, &steering_mailbox, &follow_up_mailbox,
            ),
        }
    }
}

/// pipeline 실행 중 도착한 명령 처리. ζ-5d: Steer/FollowUp 의 mailbox push 추가.
///
/// - `Shutdown` → ack + (Immediate 시) cancel.
/// - `Steer` → steering mailbox push (next turn B9 가 drain).
/// - `FollowUp` → follow_up mailbox push (현 run Soft Stop 후 A3 가 drain).
/// - `UpdateConfig` / `Start` / `Resume` / `None` → drop (각자 *idle 또는
///   typestate 책임*).
fn handle_mid_run_command<C: CustomMsg>(
    mid_cmd: Option<KernelCommand<C>>,
    cancel: &CancellationToken,
    steering_mailbox: &Mailbox<C>,
    follow_up_mailbox: &Mailbox<C>,
) {
    match mid_cmd {
        Some(KernelCommand::Shutdown { kind, ack }) => {
            if matches!(kind, ShutdownKind::Immediate) {
                cancel.cancel();
            }
            let _ = ack.send(());
        }
        Some(KernelCommand::Steer { message }) => {
            steering_mailbox
                .lock()
                .expect("steering_mailbox mutex poisoned")
                .push_back(message);
        }
        Some(KernelCommand::FollowUp { message }) => {
            follow_up_mailbox
                .lock()
                .expect("follow_up_mailbox mutex poisoned")
                .push_back(message);
        }
        // UpdateConfig / Start / Resume / None → drop.
        _ => {}
    }
}

/// idle 시점 명령 dispatch — Steer / FollowUp / UpdateConfig / Shutdown.
///
/// 반환값: `true` 면 main loop 종료 (Shutdown 만 해당).
///
/// # Panics
///
/// `KernelCommand::Start` / `Resume` 전달 시 `unreachable!()` — 본 함수는 *idle
/// arm* 만 처리. Start/Resume 은 `run()` 의 별 arm 에서 처리.
fn dispatch_idle_command<C: CustomMsg>(
    cmd: KernelCommand<C>,
    cancel: &CancellationToken,
    config: &mut KernelConfig,
    state: &mut RunState<C>,
) -> bool {
    match cmd {
        KernelCommand::Start { .. } | KernelCommand::Resume => {
            unreachable!("Start/Resume must be handled in run() not dispatch_idle_command")
        }
        KernelCommand::Steer { message } => {
            state
                .steering_queue
                .lock()
                .expect("steering_queue mutex poisoned")
                .push_back(message);
            false
        }
        KernelCommand::FollowUp { message } => {
            state
                .follow_up_queue
                .lock()
                .expect("follow_up_queue mutex poisoned")
                .push_back(message);
            false
        }
        KernelCommand::UpdateConfig(patch) => {
            apply_patch(config, patch);
            false
        }
        KernelCommand::Shutdown { kind, ack } => {
            if matches!(kind, ShutdownKind::Immediate) {
                cancel.cancel();
            }
            let _ = ack.send(());
            true
        }
    }
}

/// `ConfigPatch` 의 `Some(v)` 필드만 `KernelConfig` 에 반영.
fn apply_patch(config: &mut KernelConfig, patch: ConfigPatch) {
    if let Some(v) = patch.llm_deadline {
        config.llm_deadline = v;
    }
    if let Some(v) = patch.hook_deadline {
        config.hook_deadline = v;
    }
    if let Some(v) = patch.cancel_grace_period {
        config.cancel_grace_period = v;
    }
    if let Some(v) = patch.tool_deadline {
        config.tool_deadline = v;
    }
    if let Some(v) = patch.tool_execution {
        config.default_tool_execution = v;
    }
}
