//! `IdleChatBuilder<C, L, K, B, P>` — generic typestate builder.
//!
//! `L` / `K` / `B` / `P` 가 typestate 역할 — `L = NoLlm` 일 때 `build` 메서드
//! *impl 자체 부재* (LlmClient bound 불만족) 로 *컴파일 강제*. `BuildError::
//! MissingLlm` 같은 runtime 표면 불필요 (ground-truth § 2 타입으로 invariant 강제).
//!
//! defaults: `NoLlm` / `SystemClock` / `DefaultChatBehavior` / `NoPersister`.
//! `P = NoPersister` 면 routing task 가 commits 드레인만, typed P 면 inline save.
//! session_id 누락은 runtime panic — typestate sub-state 미도입 (디자인 결정 §1,
//! `docs/history/eta-2c-resume.md`).
//!
//! production default clock 은 `SystemClock` — `std::time::Instant::now()` passthrough.
//! kernel 의 `MockClock` 은 *test-only* 라 chat-loop 가 자기 production clock 보유.

use std::marker::PhantomData;
use std::sync::Arc;

use tokio::sync::{Mutex, broadcast, mpsc};

use fug_kernel::{
    Clock, CommitSaver, KernelConfig, KernelHandle, LlmClient, NoPersister, PersistErrorHandler,
    Persister, PersisterCommitSaver, default_handler,
};
use fug_types::{AgentMessage, Committed, CustomMsg, SessionId};

use crate::chat::behavior::{ChatBehavior, DefaultChatBehavior};
use crate::chat::hooks::ChatHooks;
use crate::chat::idle::IdleChat;
use crate::chat::registry::ChatToolRegistry;
use crate::chat::routing::{
    ChatChannels, ChatRoutingOutputs, DEFAULT_CHAT_EVENT_BUFFER, DEFAULT_CHAT_OUTCOME_BUFFER,
    PersistenceHandlers, spawn_routing_task,
};

// 공유 builder marker — `fug_loop::{NoLlm, SystemClock}` 의 sub-module 진입점
// (외부 path `fug_loop::chat::NoLlm` / `fug_loop::chat::SystemClock` 보존).
pub use crate::{NoLlm, SystemClock};

/// `IdleChat` 진입을 위한 builder. typestate 4 param: `L` (LlmClient), `K` (Clock),
/// `B` (ChatBehavior), `P` (Persister, η-2c).
///
/// - 초기 상태: `L = NoLlm`, `K = SystemClock`, `B = DefaultChatBehavior`,
///   `P = NoPersister`.
/// - `llm(...)` 호출이 `L` 을 *typed LlmClient* 로 전이.
/// - `clock(...)` 호출이 `K` 를 *typed Clock* 으로 교체.
/// - `behavior(...)` 호출이 `B` 를 *사용자 정의 ChatBehavior* 로 교체 (η-2b).
/// - `persister(...)` 호출이 `P` 를 *typed Persister* 로 교체 (η-2c) — 반드시
///   `.session_id(...)` 와 함께 호출. 누락 시 *build() runtime panic*.
/// - `max_turns(...)` / `session_id(...)` / `persist_error_handler(...)` 는
///   *별 slot setter* — typestate 전이와 무관, 호출 순서 무관.
/// - `build().await` 는 `L: LlmClient` + `K: Clock` + `B: ChatBehavior<C>` +
///   (`P = NoPersister` 또는 `P: Persister<C>`) 일 때만 impl — *llm 미설정 시
///   호출 자체 컴파일 에러*.
///
/// # 예시 — 기본
///
/// ```rust,no_run
/// use fug_loop::chat::IdleChat;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let _idle = IdleChat::<NoCustom>::builder()
///     .llm(EmptyLlm)
///     .system_prompt("You are concise.")
///     .build()
///     .await;
/// # }
/// ```
///
/// # 예시 — η-2b custom behavior + max_turns
///
/// ```rust,no_run
/// use async_trait::async_trait;
/// use fug_loop::chat::{ChatBehavior, IdleChat};
/// use fug_kernel::{EmptyLlm, HookCtx};
/// use fug_types::NoCustom;
///
/// struct AlwaysStop;
///
/// #[async_trait]
/// impl ChatBehavior<NoCustom> for AlwaysStop {
///     async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
///         true
///     }
/// }
///
/// # async fn flow() {
/// // .behavior(...).max_turns(...) ↔ .max_turns(...).behavior(...) 둘 다 동등.
/// let _idle = IdleChat::<NoCustom>::builder()
///     .llm(EmptyLlm)
///     .behavior(AlwaysStop)
///     .max_turns(20)
///     .build()
///     .await;
/// # }
/// ```
///
/// LLM 미설정 상태에서 build 시도 — *컴파일 에러* (typestate 강제):
///
/// ```compile_fail
/// use fug_loop::chat::IdleChat;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// // llm 호출 안 함 → L = NoLlm → build 메서드 미존재.
/// let _idle = IdleChat::<NoCustom>::builder().build().await;
/// # }
/// ```
#[must_use = "IdleChatBuilder 는 `build().await` 호출 전에는 idle handle 을 만들지 않습니다"]
pub struct IdleChatBuilder<
    C: CustomMsg,
    L = NoLlm,
    K = SystemClock,
    B = DefaultChatBehavior,
    P = NoPersister,
> {
    llm: L,
    tools: ChatToolRegistry,
    system_prompt: Option<String>,
    config: KernelConfig,
    clock: K,
    behavior: B,
    max_turns: Option<u32>,
    persister: P,
    session_id: Option<SessionId>,
    error_handler: Arc<dyn PersistErrorHandler>,
    /// FUG-93 — *file-backed resume* 의 spawn-time *transcript preload*. 일반
    /// builder 흐름 default 빈 Vec. `.preload_transcript(...)` setter 가 채우면
    /// `assemble` 자리 `KernelHandle::builder().initial_transcript(...)` 로 흘러
    /// actor `state.transcript` 사전 주입.
    preload_transcript: Vec<Committed<AgentMessage<C>>>,
    _phantom: PhantomData<fn(C) -> C>,
}

impl<C: CustomMsg> IdleChatBuilder<C, NoLlm, SystemClock, DefaultChatBehavior, NoPersister> {
    /// 기본 builder — defaults: `NoLlm` / `SystemClock` / `DefaultChatBehavior` /
    /// `NoPersister`. `error_handler` = `EprintlnHandler`.
    pub fn new() -> Self {
        Self {
            llm: NoLlm,
            tools: ChatToolRegistry::new(),
            system_prompt: None,
            config: KernelConfig::new(),
            clock: SystemClock,
            behavior: DefaultChatBehavior,
            max_turns: None,
            persister: NoPersister,
            session_id: None,
            error_handler: default_handler(),
            preload_transcript: Vec::new(),
            _phantom: PhantomData,
        }
    }
}

impl<C: CustomMsg> Default
    for IdleChatBuilder<C, NoLlm, SystemClock, DefaultChatBehavior, NoPersister>
{
    fn default() -> Self {
        Self::new()
    }
}

impl<C: CustomMsg, L, K, B, P> IdleChatBuilder<C, L, K, B, P> {
    /// LlmClient 를 설정. typestate 전이 — `L` 가 `NewL` 로 교체된 새 builder 반환.
    pub fn llm<NewL: LlmClient + Send + 'static>(
        self,
        llm: NewL,
    ) -> IdleChatBuilder<C, NewL, K, B, P> {
        IdleChatBuilder {
            llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            config: self.config,
            clock: self.clock,
            behavior: self.behavior,
            max_turns: self.max_turns,
            persister: self.persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
            preload_transcript: self.preload_transcript,
            _phantom: PhantomData,
        }
    }

    /// Clock 을 설정. typestate 전이 — `K` 가 `NewK` 로 교체된 새 builder 반환.
    pub fn clock<NewK: Clock + Send + 'static>(
        self,
        clock: NewK,
    ) -> IdleChatBuilder<C, L, NewK, B, P> {
        IdleChatBuilder {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            config: self.config,
            clock,
            behavior: self.behavior,
            max_turns: self.max_turns,
            persister: self.persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
            preload_transcript: self.preload_transcript,
            _phantom: PhantomData,
        }
    }

    /// ChatBehavior 를 설정. typestate 전이 — `B` 가 `NewB` 로 교체된 새 builder
    /// 반환. self 소비 → 원 builder use after move 차단 (typestate 강제).
    ///
    /// `.max_turns(...)` 와 *호출 순서 무관* — typestate 전이 시 `max_turns`
    /// 필드도 *그대로 carry over*. 둘 다 호출 시 `should_stop` 는 OR 결합.
    ///
    /// # `.behavior(...)` 후 원 builder 사용 — *use after move* 컴파일 에러:
    ///
    /// ```compile_fail
    /// use fug_loop::chat::{DefaultChatBehavior, IdleChat};
    /// use fug_kernel::EmptyLlm;
    /// use fug_types::NoCustom;
    ///
    /// # async fn flow() {
    /// let builder = IdleChat::<NoCustom>::builder().llm(EmptyLlm);
    /// let _evolved = builder.behavior(DefaultChatBehavior);
    /// // .behavior(self, ...) 가 self 소비 → 원 builder use-after-move (E0382).
    /// let _ = builder.system_prompt("hi");
    /// # }
    /// ```
    pub fn behavior<NewB>(self, behavior: NewB) -> IdleChatBuilder<C, L, K, NewB, P> {
        IdleChatBuilder {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            config: self.config,
            clock: self.clock,
            behavior,
            max_turns: self.max_turns,
            persister: self.persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
            preload_transcript: self.preload_transcript,
            _phantom: PhantomData,
        }
    }

    /// Persister 를 설정 (η-2c). typestate 전이 — `P` 가 `NewP` 로 교체된 새
    /// builder 반환. self 소비.
    ///
    /// `.session_id(...)` 와 *함께 호출 필수* — typed persister 에서 session_id
    /// 누락 시 `build()` *runtime panic* (디자인 결정 § 1, `docs/history/
    /// eta-2c-resume.md`).
    pub fn persister<NewP>(self, persister: NewP) -> IdleChatBuilder<C, L, K, B, NewP> {
        IdleChatBuilder {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            config: self.config,
            clock: self.clock,
            behavior: self.behavior,
            max_turns: self.max_turns,
            persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
            preload_transcript: self.preload_transcript,
            _phantom: PhantomData,
        }
    }

    /// SessionId 를 설정 (η-2c). persister 와 함께 호출 (호출 순서 무관) — typed
    /// persister 에서 누락 시 build panic.
    ///
    /// `P = NoPersister` 일 때 호출해도 *효과 없음* (routing task 가 사용 안 함).
    pub fn session_id(mut self, session_id: SessionId) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// PersistErrorHandler 를 설정 (η-2c). default 는 `EprintlnHandler`. tracing
    /// dep 추가 / ChatEvent broadcast 등 *비파괴 교체* 진입점.
    pub fn persist_error_handler(mut self, handler: impl PersistErrorHandler + 'static) -> Self {
        self.error_handler = Arc::new(handler);
        self
    }

    /// 최대 turn 수 설정 — 도달 시 kernel B8 Hard-stop (`Stop::StopAfterTurn`).
    /// `None` (default) 면 limit 없음. `.behavior(...)` 와 호출 순서 무관.
    ///
    /// 권장 `max_turns ≥ 1` — `0` 입력 시 *첫 turn 후 즉시 종료* (의도된 동작이라
    /// 별 validation 없음).
    pub fn max_turns(mut self, max_turns: u32) -> Self {
        self.max_turns = Some(max_turns);
        self
    }

    /// ChatToolRegistry 를 설정 (default: empty).
    pub fn tools(mut self, tools: ChatToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    /// system_prompt 를 설정 (default: `None`).
    pub fn system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(prompt.into());
        self
    }

    /// KernelConfig 를 설정 (default: `KernelConfig::new()`).
    pub fn config(mut self, cfg: KernelConfig) -> Self {
        self.config = cfg;
        self
    }

    /// `KernelConfig.model` 의 *편의 chain* (FUG-48). `.config(cfg)` 의 *전체
    /// 명시* 와 공존 — 호출 순서 무관, `.config()` 이후 `.model()` 호출 시 cfg.model
    /// 을 *덮어쓰기*.
    ///
    /// FUG-46 의 *driver 명시 책임* 자리를 1-line 명시.
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.config.model = Some(model.into());
        self
    }

    /// `KernelConfig.max_tokens` 의 *편의 chain* (FUG-48). `.model(...)` 자리와
    /// 평행 패턴 (FUG-46 의 2-field 정합).
    ///
    /// Anthropic Messages API 의 `max_tokens` *required* — driver / Application
    /// 명시 책임.
    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.config.max_tokens = Some(max_tokens);
        self
    }

    /// FUG-93 — *file-backed resume* 의 spawn-time *transcript preload*. 일반
    /// 새 session 흐름은 호출 부재 (default 빈 Vec). `--resume <id>` 자리는
    /// driver 가 `Persister::load_session(...)` (또는 `IdleChat::load_session_for_resume`)
    /// 결과를 본 setter 로 흘려보냄.
    ///
    /// `build()` / `build_with_persister()` 자리 `assemble` 가 `KernelHandle::
    /// builder().initial_transcript(...)` 로 흘려 actor `state.transcript` 사전
    /// 주입. 후속 `IdleChat::resume()` 호출 자리 `KernelCommand::Resume` 의
    /// `setup.transcript.last()` 검증 PASS path (User / ToolResult 자리).
    ///
    /// 빈 Vec preload 자리 (jsonl 부재 / empty session) 는 `setup.transcript.
    /// last() = None` → `Stop::InvalidResume` 자연 흐름 — driver 측에서 `--resume`
    /// 자리에 `preload_transcript.is_empty()` 분기로 *idle.start_with_text(...)*
    /// 또는 사용자 안내 자연 자리.
    pub fn preload_transcript(mut self, transcript: Vec<Committed<AgentMessage<C>>>) -> Self {
        self.preload_transcript = transcript;
        self
    }
}

/// 두 build impl 공통 본체에 전달되는 *consumed fields* (P 와 session_id 제외).
///
/// crate-private struct. `IdleChatBuilder` 의 `.into_parts(self) -> (BuildParts,
/// P, Option<SessionId>)` 로 추출 → typed persister 분기가 `(P, session_id)` 를
/// saver 로 흡수 → `assemble(parts, saver)` 호출.
struct BuildParts<C: CustomMsg, L, K, B> {
    llm: L,
    tools: ChatToolRegistry,
    system_prompt: Option<String>,
    config: KernelConfig,
    clock: K,
    behavior: B,
    max_turns: Option<u32>,
    error_handler: Arc<dyn PersistErrorHandler>,
    preload_transcript: Vec<Committed<AgentMessage<C>>>,
    _phantom: PhantomData<fn(C) -> C>,
}

impl<C, L, K, B, P> IdleChatBuilder<C, L, K, B, P>
where
    C: CustomMsg,
{
    /// `self` 를 `(BuildParts, P, Option<SessionId>)` 로 분해 — `BuildParts` 는
    /// build 본체로, `(P, session_id)` 는 typed persister 분기가 saver 로 흡수.
    fn into_parts(self) -> (BuildParts<C, L, K, B>, P, Option<SessionId>) {
        let parts = BuildParts {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            config: self.config,
            clock: self.clock,
            behavior: self.behavior,
            max_turns: self.max_turns,
            error_handler: self.error_handler,
            preload_transcript: self.preload_transcript,
            _phantom: PhantomData,
        };
        (parts, self.persister, self.session_id)
    }
}

/// `BuildParts` + saver 로 kernel actor spawn + routing task 조립 — 두 build
/// impl 공통 본체.
async fn assemble<C, L, K, B>(
    parts: BuildParts<C, L, K, B>,
    saver: Option<Arc<dyn CommitSaver<C>>>,
) -> IdleChat<C>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
    B: ChatBehavior<C> + Send + Sync + 'static,
{
    let hooks = ChatHooks::assemble(parts.system_prompt, parts.behavior, parts.max_turns);
    let active_handle = KernelHandle::builder::<C>()
        .config(parts.config)
        .initial_transcript(parts.preload_transcript)
        .spawn(hooks, parts.llm, parts.clock, parts.tools.into_inner())
        .ready()
        .await;

    let (events_tx, _events_rx) =
        broadcast::channel::<crate::chat::event::ChatEvent<C>>(DEFAULT_CHAT_EVENT_BUFFER);
    let (outcomes_tx, outcomes_rx) =
        mpsc::channel::<fug_kernel::RunOutcome<C>>(DEFAULT_CHAT_OUTCOME_BUFFER);

    let routing_task = spawn_routing_task::<C>(
        active_handle.events,
        active_handle.commits,
        active_handle.outcomes,
        ChatRoutingOutputs {
            events_tx: events_tx.clone(),
            outcomes_tx,
        },
        PersistenceHandlers {
            saver,
            error_handler: parts.error_handler,
        },
    );

    let chat_channels = Arc::new(ChatChannels {
        events_tx,
        outcomes_rx: Mutex::new(outcomes_rx),
    });

    IdleChat::from_parts(
        active_handle.commands,
        active_handle.cancel,
        chat_channels,
        Some(routing_task),
    )
}

/// `P = NoPersister` 분기 — routing task 가 commits 드레인만.
impl<C, L, K, B> IdleChatBuilder<C, L, K, B, NoPersister>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
    B: ChatBehavior<C> + Send + Sync + 'static,
{
    /// kernel actor spawn + ready barrier 통과 + routing task spawn → `IdleChat`.
    ///
    /// LlmClient 필수 bound (`L: LlmClient`) 가 *typestate 컴파일 강제* — `NoLlm`
    /// 상태에서는 본 메서드 *impl 자체 부재* (호출 시 compile error).
    pub async fn build(self) -> IdleChat<C> {
        let (parts, _persister, _session_id) = self.into_parts();
        assemble(parts, None).await
    }
}

/// `P: Persister<C>` 분기 — routing task 가 commits arm 안 *inline `save(...)`*.
/// `session_id` 필수 (누락 시 *runtime panic*).
impl<C, L, K, B, P> IdleChatBuilder<C, L, K, B, P>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
    B: ChatBehavior<C> + Send + Sync + 'static,
    P: Persister<C> + Send + Sync + 'static,
{
    /// kernel actor spawn + ready barrier 통과 + routing task spawn (with
    /// persister wiring) → `IdleChat`.
    ///
    /// # Panics
    ///
    /// `.persister(...)` 호출 후 `.session_id(...)` 누락 시 *panic*. 의도: typed
    /// persister 의 *어느 파일에 쓸까* 정보 부재는 *프로그래머 오류*. 디자인
    /// 결정 § 1 의 (a) runtime check 정책 — sub-typestate 미도입.
    pub async fn build_with_persister(self) -> IdleChat<C> {
        let (parts, persister, session_id) = self.into_parts();
        let session_id = session_id
            .expect("session_id 누락 — .persister(...) 호출 후 .session_id(SessionId(...)) 필수");
        let saver: Arc<dyn CommitSaver<C>> =
            Arc::new(PersisterCommitSaver::new(persister, session_id));
        assemble(parts, Some(saver)).await
    }
}

#[cfg(test)]
mod tests;
