//! `KernelHandle::builder()` 진입점 + Ready barrier typestate (chain 4).
//!
//! 03-channels.md 의 6 채널 중 5개 (commands/cancel/events/commits/outcomes)
//! 의 *driver 측 끝점* 묶음 — hooks 는 trait callback 이라 handle 무관.
//!
//! ζ-3 시점 동작:
//! - `build()`: channel 들 생성 + struct 조립. kernel actor *spawn 안 함* —
//!   actor 측 끝점 (commands receiver / events·commits·outcomes sender) 은
//!   *drop* 됨.
//! - `ready().await`: self 소비 변환만. 실 명령 처리는 ζ-5c.
//!
//! → ζ-3 시점에 명령 송신 시도하면 `Err(SendError)` (receiver dropped). 본 task
//! 의 단위 테스트는 *시그니처 조립만* 확인.

use std::marker::PhantomData;
use std::sync::Arc;

use fug_types::{AgentEvent, AgentMessage, Committed, CustomMsg, Usage};
use tokio::sync::{broadcast, mpsc, oneshot, RwLock};
use tokio_util::sync::CancellationToken;

use crate::actor::{KernelActor, KernelActorChannels};
use crate::clock::Clock;
use crate::command::KernelCommand;
use crate::config::KernelConfig;
use crate::hooks::KernelHooks;
use crate::llm::LlmClient;
use crate::usage::TokenUsageState;
use crate::state::RunOutcome;
use crate::tool::ToolRegistry;

/// commands mpsc 의 디폴트 버퍼 (03-channels.md A).
pub const DEFAULT_COMMAND_BUFFER: usize = 64;
/// events broadcast 의 디폴트 버퍼.
pub const DEFAULT_EVENT_BUFFER: usize = 256;
/// commits mpsc 의 디폴트 버퍼.
pub const DEFAULT_COMMIT_BUFFER: usize = 128;
/// outcomes mpsc 의 디폴트 버퍼.
pub const DEFAULT_OUTCOME_BUFFER: usize = 8;

/// `KernelHandle::builder()` 진입점 — namespace marker.
///
/// 실제 인스턴스 보유 없음 — `KernelHandle::builder::<NoCustom>()` 식으로 호출.
pub struct KernelHandle;

impl KernelHandle {
    /// 빌더 진입점.
    pub fn builder<C: CustomMsg>() -> HandleBuilder<C> {
        HandleBuilder::new()
    }
}

/// `KernelHandle` 의 구성을 모으는 빌더.
///
/// `#[non_exhaustive]` — 후속 옵션 (command_buffer/outcome_buffer 노출 등)
/// 추가가 비파괴.
///
/// # 예시
///
/// ```
/// use fug_kernel::{KernelConfig, KernelHandle};
/// use fug_types::NoCustom;
///
/// let _ready = KernelHandle::builder::<NoCustom>()
///     .config(KernelConfig::new())
///     .commit_buffer(64)
///     .event_buffer(128)
///     .build();
/// ```
#[non_exhaustive]
pub struct HandleBuilder<C: CustomMsg> {
    config: KernelConfig,
    commit_buffer: usize,
    event_buffer: usize,
    initial_transcript: Vec<Committed<AgentMessage<C>>>,
    _marker: PhantomData<C>,
}

impl<C: CustomMsg> HandleBuilder<C> {
    /// 디폴트 구성으로 빌더 생성.
    fn new() -> Self {
        Self {
            config: KernelConfig::new(),
            commit_buffer: DEFAULT_COMMIT_BUFFER,
            event_buffer: DEFAULT_EVENT_BUFFER,
            initial_transcript: Vec::new(),
            _marker: PhantomData,
        }
    }

    /// kernel runtime config 지정.
    pub fn config(mut self, cfg: KernelConfig) -> Self {
        self.config = cfg;
        self
    }

    /// commits mpsc 버퍼 크기.
    pub fn commit_buffer(mut self, n: usize) -> Self {
        self.commit_buffer = n;
        self
    }

    /// FUG-93 — *file-backed resume* 의 spawn-time *transcript preload*. 일반
    /// spawn 자리는 호출 부재 (default 빈 Vec). `--resume <id>` 자리는 chat-loop
    /// builder (`IdleChatBuilder.preload_transcript(...)`) 가 본 setter 로 흘려보냄.
    ///
    /// spawn 시 actor `state.transcript` 사전 주입 → `KernelCommand::Resume` 의
    /// `setup` 자리 `transcript.last()` 검증 PASS path.
    pub fn initial_transcript(mut self, transcript: Vec<Committed<AgentMessage<C>>>) -> Self {
        self.initial_transcript = transcript;
        self
    }

    /// events broadcast 버퍼 크기.
    pub fn event_buffer(mut self, n: usize) -> Self {
        self.event_buffer = n;
        self
    }

    /// channel 들 생성 + `ReadyHandle` 조립.
    ///
    /// ζ-3 시점: kernel actor *spawn 안 함*. ζ-5c 에서 KernelActor 가 actor
    /// 측 끝점 (`commands_rx` 등) 을 가져감.
    pub fn build(self) -> ReadyHandle<C> {
        let (commands_tx, _commands_rx) =
            mpsc::channel::<KernelCommand<C>>(DEFAULT_COMMAND_BUFFER);
        let (_events_tx, events_rx) =
            broadcast::channel::<AgentEvent<C>>(self.event_buffer);
        let (_commits_tx, commits_rx) =
            mpsc::channel::<Committed<AgentMessage<C>>>(self.commit_buffer);
        let (_outcomes_tx, outcomes_rx) =
            mpsc::channel::<RunOutcome<C>>(DEFAULT_OUTCOME_BUFFER);
        let cancel = CancellationToken::new();
        // config 는 ζ-5c 의 KernelActor 가 받아갈 자리. KernelConfig 가 Drop
        // impl 없어 drop() 은 clippy::drop_non_drop 빨강 — `let _ = ` 로 명시 discard.
        let _ = self.config;

        ReadyHandle {
            commands: commands_tx,
            cancel,
            events: events_rx,
            commits: commits_rx,
            outcomes: outcomes_rx,
            ready_signal_tx: None, // test-only path — actor 미spawn.
            usage: Arc::new(RwLock::new(TokenUsageState::default())),
        }
    }

    /// adapter 4 (`hooks` / `llm` / `clock` / `tools`) 받아 `KernelActor` 를
    /// `tokio::spawn` 한 후 `ReadyHandle` 반환. *production 진입점*.
    ///
    /// ζ-3 의 `build()` 는 *test-only* — actor 미spawn 이라 commands 송신 시
    /// receiver drop. `spawn()` 가 그 한계 보완.
    ///
    /// # Required practices
    ///
    /// - `H` / `L` / `K` 는 `+ Send + 'static` — `tokio::spawn` 요구.
    /// - `ReadyHandle::ready()` 호출 후에야 actor 가 명령 처리 — *런타임 oneshot
    ///   signal* (디자인 결정 6).
    ///
    /// # 예시
    ///
    /// ```rust,no_run
    /// # use fug_kernel::{KernelConfig, KernelHandle, NoopHooks, EmptyLlm, MockClock, ToolRegistry};
    /// # use fug_types::NoCustom;
    /// # async fn flow() {
    /// let active = KernelHandle::builder::<NoCustom>()
    ///     .config(KernelConfig::new())
    ///     .build()
    ///     .ready()
    ///     .await;
    /// drop(active);
    /// // production 진입:
    /// let active = KernelHandle::builder::<NoCustom>()
    ///     .spawn(NoopHooks, EmptyLlm, MockClock, ToolRegistry::new())
    ///     .ready()
    ///     .await;
    /// drop(active);
    /// # }
    /// ```
    pub fn spawn<H, L, K>(
        self,
        hooks: H,
        llm: L,
        clock: K,
        tools: ToolRegistry,
    ) -> ReadyHandle<C>
    where
        H: KernelHooks<C> + Send + 'static,
        L: LlmClient + Send + 'static,
        K: Clock + Send + 'static,
    {
        let (commands_tx, commands_rx) =
            mpsc::channel::<KernelCommand<C>>(DEFAULT_COMMAND_BUFFER);
        let (events_tx, events_rx) =
            broadcast::channel::<AgentEvent<C>>(self.event_buffer);
        let (commits_tx, commits_rx) =
            mpsc::channel::<Committed<AgentMessage<C>>>(self.commit_buffer);
        let (outcomes_tx, outcomes_rx) =
            mpsc::channel::<RunOutcome<C>>(DEFAULT_OUTCOME_BUFFER);
        let cancel = CancellationToken::new();
        let (ready_signal_tx, ready_signal_rx) = oneshot::channel::<()>();
        // FUG-66 — actor와 ActiveHandle이 같은 Arc<RwLock<...>>을 공유. actor는 write,
        // handle은 read.
        let usage = Arc::new(RwLock::new(TokenUsageState::default()));

        let actor = KernelActor::new(
            self.config,
            hooks,
            llm,
            clock,
            tools,
            KernelActorChannels {
                commands_rx,
                events_tx: events_tx.clone(),
                commits_tx,
                outcomes_tx,
                cancel: cancel.clone(),
                ready_signal_rx,
                usage: usage.clone(),
                initial_transcript: self.initial_transcript,
            },
        );
        tokio::spawn(actor.run());

        ReadyHandle {
            commands: commands_tx,
            cancel,
            events: events_rx,
            commits: commits_rx,
            outcomes: outcomes_rx,
            ready_signal_tx: Some(ready_signal_tx),
            usage,
        }
    }
}

/// 명령 송신 *전* 상태의 handle — typestate chain 4 (Ready barrier).
///
/// 모든 필드 private — 외부에서 `commands` 접근 불가. `ready().await` 호출로
/// `ActiveHandle` 변환 후에만 명령 송신 가능. driver 가 handle 받자마자
/// 명령 보내 *0 subscriber 상태에서 첫 이벤트 유실* 막는 컴파일-타임 강제
/// (03-channels.md "왜 ready barrier").
///
/// # Required practices
///
/// - 본 struct 의 필드를 *pub 로 노출하지 않는다* — Ready barrier 의 핵심.
/// - drop 시 모든 channel 끝점도 drop. ζ-3 시점에는 *actor 가 이미 없는 상태*
///   라 추가 영향 없음 (ζ-5c 부터 actor shutdown 신호로 작동).
///
/// # 예시 — `ready().await` 후 `ActiveHandle` 획득
///
/// ```rust,no_run
/// use fug_kernel::KernelHandle;
/// use fug_types::NoCustom;
///
/// async fn flow() {
///     let ready = KernelHandle::builder::<NoCustom>().build();
///     let _active = ready.ready().await;
/// }
/// ```
///
/// Ready barrier — `commands` 필드 *외부 접근 불가* 증명:
///
/// ```compile_fail
/// use fug_kernel::{KernelCommand, KernelHandle};
/// use fug_types::NoCustom;
///
/// let ready = KernelHandle::builder::<NoCustom>().build();
/// // commands 필드는 ActiveHandle 에만 *pub*. ReadyHandle 의 동명 필드는 private.
/// let _ = ready.commands.try_send(KernelCommand::Resume);
/// ```
#[must_use = "ReadyHandle 는 `ready().await` 호출 전에 명령 송신이 불가합니다"]
pub struct ReadyHandle<C: CustomMsg> {
    commands: mpsc::Sender<KernelCommand<C>>,
    cancel: CancellationToken,
    events: broadcast::Receiver<AgentEvent<C>>,
    commits: mpsc::Receiver<Committed<AgentMessage<C>>>,
    outcomes: mpsc::Receiver<RunOutcome<C>>,
    /// `spawn()` 경로면 `Some(tx)`. `ready()` 가 송신 → actor 의
    /// `ready_signal_rx` 가 receive → main loop 진입. `build()` (test-only) 경로면
    /// `None` (actor 미spawn 이라 signal 무의미).
    ready_signal_tx: Option<oneshot::Sender<()>>,
    /// FUG-66 — actor가 공유하는 token usage state. ready() 호출 시 ActiveHandle로 전달.
    usage: Arc<RwLock<TokenUsageState>>,
}

impl<C: CustomMsg> ReadyHandle<C> {
    /// `self` 소비하며 명령 송신 가능한 `ActiveHandle` 로 변환.
    ///
    /// `spawn()` 경로면 *런타임 oneshot signal* 송신 → actor 가 명령 처리 진입.
    /// `build()` 경로면 signal 없음 (actor 미spawn).
    pub async fn ready(mut self) -> ActiveHandle<C> {
        if let Some(tx) = self.ready_signal_tx.take() {
            let _ = tx.send(());
        }
        ActiveHandle {
            commands: self.commands,
            cancel: self.cancel,
            events: self.events,
            commits: self.commits,
            outcomes: self.outcomes,
            usage: self.usage,
        }
    }
}

/// 명령 송신 *가능* 상태의 handle.
///
/// 모든 필드 pub — driver 가 직접 사용 (commands send, events subscribe,
/// commits 영속화, outcomes 수신, cancel 발동).
///
/// # Required practices
///
/// - drop 시 kernel actor 도 종료 신호 받음 (ζ-5c 의 channel close detect).
/// - `cancel.cancel()` 은 *언제든* 비차단 호출 가능 — 03-channels.md "abort".
///
/// # 예시
///
/// ```rust,no_run
/// use fug_kernel::KernelHandle;
/// use fug_types::NoCustom;
///
/// async fn flow() {
///     let active = KernelHandle::builder::<NoCustom>().build().ready().await;
///     active.cancel.cancel();
/// }
/// ```
#[must_use = "ActiveHandle 를 drop 하면 kernel actor 도 shutdown 됩니다"]
pub struct ActiveHandle<C: CustomMsg> {
    /// 명령 송신 (Start/Resume/Steer/.../Shutdown).
    pub commands: mpsc::Sender<KernelCommand<C>>,
    /// abort 신호.
    pub cancel: CancellationToken,
    /// 이벤트 broadcast 구독.
    pub events: broadcast::Receiver<AgentEvent<C>>,
    /// commits mpsc 수신 (영속화 라우팅).
    pub commits: mpsc::Receiver<Committed<AgentMessage<C>>>,
    /// run outcome mpsc 수신 (run 당 1).
    pub outcomes: mpsc::Receiver<RunOutcome<C>>,
    /// FUG-66 — actor와 공유하는 token usage state. `token_usage()`로 조회.
    pub(crate) usage: Arc<RwLock<TokenUsageState>>,
}

impl<C: CustomMsg> ActiveHandle<C> {
    /// 마지막 turn의 token usage snapshot. LLM 응답이 한 번도 합성되지 않았다면 `None`.
    ///
    /// Anthropic API의 `input_tokens`는 매 turn 누적 context 크기 자체이므로,
    /// 반환된 `Usage.input_tokens`는 *현재 context 사용량*과 같다.
    pub async fn token_usage(&self) -> Option<Usage> {
        let state = self.usage.read().await;
        Some(Usage {
            input_tokens: state.last_input_tokens?,
            output_tokens: state.last_output_tokens?,
        })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use fug_types::NoCustom;

    use super::*;

    #[rstest]
    fn builder_default_buffers_use_module_constants() {
        // arrange + act
        let builder = HandleBuilder::<NoCustom>::new();

        // assert
        assert_eq!(DEFAULT_COMMIT_BUFFER, builder.commit_buffer);
        assert_eq!(DEFAULT_EVENT_BUFFER, builder.event_buffer);
    }

    #[rstest]
    fn builder_chain_overrides_buffers() {
        // arrange + act
        let builder = HandleBuilder::<NoCustom>::new()
            .commit_buffer(16)
            .event_buffer(32);

        // assert
        assert_eq!(16, builder.commit_buffer);
        assert_eq!(32, builder.event_buffer);
    }

    #[rstest]
    fn builder_config_override_applies() {
        // arrange
        let mut cfg = KernelConfig::new();
        cfg.llm_deadline = std::time::Duration::from_secs(120);

        // act
        let builder = HandleBuilder::<NoCustom>::new().config(cfg.clone());

        // assert
        assert_eq!(cfg, builder.config);
    }

    #[tokio::test]
    async fn ready_handle_converts_to_active_handle() {
        // arrange
        let ready = KernelHandle::builder::<NoCustom>().build();

        // act
        let active = ready.ready().await;

        // assert — ActiveHandle 의 commands sender 가 *존재* (Ready barrier 통과)
        assert!(!active.cancel.is_cancelled());
        assert_eq!(DEFAULT_COMMAND_BUFFER, active.commands.max_capacity());
    }

    #[tokio::test]
    async fn handle_builder_spawn_returns_ready_handle_with_actor_alive() {
        // spawn() 가 actor task + ReadyHandle 반환. ready() 후 commands 송신이
        // *spawn 된 actor* 까지 도달 — outcome 도착으로 회귀.
        use crate::testing::{EmptyLlm, MockClock, NoopHooks};
        use crate::tool::ToolRegistry;
        use crate::KernelCommand;
        use fug_types::Stop;

        let ready = KernelHandle::builder::<NoCustom>().spawn(
            NoopHooks,
            EmptyLlm,
            MockClock,
            ToolRegistry::new(),
        );
        let active = ready.ready().await;

        active
            .commands
            .send(KernelCommand::Start { prompts: Vec::new() })
            .await
            .expect("send Start");

        let mut outcomes = active.outcomes;
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), outcomes.recv())
            .await
            .expect("outcome timeout")
            .expect("outcome Some");
        // EmptyLlm + NoopHooks + Start 빈 prompts → B3 가 빈 stream → StreamError
        // 또는 NoToolCalls. 둘 다 *actor alive 회귀* 정합.
        assert!(matches!(
            outcome.stop_reason,
            Stop::StreamError { .. } | Stop::NoToolCalls
        ));
    }

    #[tokio::test]
    async fn ready_handle_ready_sends_signal_before_returning_active_handle() {
        // spawn() 의 ready_signal_tx 가 ready() 시점에 송신. test-only build()
        // 경로는 signal 없음 (ready_signal_tx == None) — ready() 가 호출되지만
        // *no-op*. 본 테스트는 *signal 송신 path* 회귀.
        use crate::testing::{EmptyLlm, MockClock, NoopHooks};
        use crate::tool::ToolRegistry;

        // spawn() 후 ready_signal_tx 가 Some. ready() 가 take() + send.
        let ready = KernelHandle::builder::<NoCustom>().spawn(
            NoopHooks,
            EmptyLlm,
            MockClock,
            ToolRegistry::new(),
        );
        assert!(ready.ready_signal_tx.is_some(), "spawn must set signal sender");

        let _active = ready.ready().await;
        // ready_signal_tx 가 take 됨 — drop 시 signal 송신 완료 후 sender drop.
        // actor 가 signal 수신해 main loop 진입 — 회귀는 *outcome 흐름 정상* 으로
        // (handle_builder_spawn_returns_ready_handle_with_actor_alive 가 cover).
    }

    /// FUG-66 — `ActiveHandle::token_usage()`의 초기 상태는 `None`.
    /// 아직 LLM 응답이 합성되지 않았으므로 `last_input_tokens`와 `last_output_tokens`가 모두
    /// `None`이고, 메서드는 둘 다 합성될 때만 `Some(Usage)`를 반환한다.
    #[tokio::test]
    async fn active_handle_token_usage_returns_none_before_any_record() {
        // arrange + act — build path (actor 미spawn). usage Arc는 default로 초기화.
        let active = KernelHandle::builder::<NoCustom>().build().ready().await;

        // assert
        assert_eq!(None, active.token_usage().await);
    }

    /// FUG-66 — actor의 usage state에 직접 record한 후 `token_usage()`가 그 값을 반환한다.
    /// (stream_assistant 통과 없이 *조회 표면*만 회귀하는 단위 자리. 실제 누적 경로는
    /// stream_assistant의 통합 test에서 검증.)
    #[tokio::test]
    async fn active_handle_token_usage_returns_some_after_record() {
        // arrange
        let active = KernelHandle::builder::<NoCustom>().build().ready().await;
        active.usage.write().await.record(Usage {
            input_tokens: 100,
            output_tokens: 42,
        });

        // act
        let usage = active.token_usage().await;

        // assert
        assert_eq!(
            Some(Usage {
                input_tokens: 100,
                output_tokens: 42,
            }),
            usage
        );
    }
}
