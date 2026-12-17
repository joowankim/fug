//! `IdleTaskBuilder<C, L, K>` — generic typestate builder.
//!
//! `L` / `K` 가 typestate 역할 — `L = NoLlm` 일 때 `build` 메서드 *impl 자체 부재*
//! (LlmClient bound 불만족) 로 *컴파일 강제*. `BuildError::MissingLlm` 같은
//! runtime 표면 불필요. § Vision alignment "§ 2 타입으로 invariant 강제" 정합.
//!
//! production default clock 은 `SystemClock` — `std::time::Instant::now()` passthrough.
//! kernel 의 `MockClock` 은 *test-only* 라 task-loop 가 자기 production clock 보유
//! (chat-loop 와 *동일 shape* — 두 mode 의 공유 utility 추출은 후속 task).
//!
//! chat-loop 와의 추가 차이:
//! - `extractor: Arc<dyn Extractor<C>>` field 추가. default 는
//!   `Arc::new(LastAssistantTextExtractor)`. `.extractor(...)` chain 으로 교체.
//! - outcomes 채널 type 이 `TaskOutcome<C>` (chat 의 `RunOutcome<C>` 와 다름) —
//!   routing task 가 extract 후 합성하여 forward.

use std::sync::Arc;

use tokio::sync::{Mutex, broadcast, mpsc};

use fug_kernel::{
    Clock, CommitSaver, KernelConfig, KernelHandle, LlmClient, NoPersister, PersistErrorHandler,
    Persister, PersisterCommitSaver, default_handler,
};
use fug_types::{CustomMsg, SessionId};

use crate::task::extractor::{Extractor, LastAssistantTextExtractor};
use crate::task::hooks::{TaskHooks, ToolGate};
use crate::task::idle::IdleTask;
use crate::task::outcome::TaskOutcome;
use crate::task::registry::TaskToolRegistry;
use crate::task::routing::{
    DEFAULT_TASK_EVENT_BUFFER, DEFAULT_TASK_OUTCOME_BUFFER, KernelRoutingInputs,
    PersistenceHandlers, TaskChannels, TaskRoutingOutputs, spawn_routing_task,
};

// 공유 builder marker — `fug_loop::{NoLlm, SystemClock}` 의 sub-module 진입점
// (외부 path `fug_loop::task::NoLlm` / `fug_loop::task::SystemClock` 보존).
pub use crate::{NoLlm, SystemClock};

/// `IdleTask` 진입을 위한 builder. typestate 2 param: `L` (LlmClient), `K` (Clock).
///
/// - 초기 상태: `L = NoLlm`, `K = SystemClock`, extractor = `LastAssistantTextExtractor`.
/// - `llm(...)` 호출이 `L` 을 *typed LlmClient* 로 전이.
/// - `clock(...)` 호출이 `K` 를 *typed Clock* 으로 교체 (default `SystemClock` 유지 가능).
/// - `extractor(...)` 호출이 default 추출기를 custom 으로 교체.
/// - `build().await` 는 `L: LlmClient + Send + 'static` + `K: Clock + Send + 'static`
///   일 때만 impl — *llm 미설정 시 호출 자체 컴파일 에러*.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_loop::task::IdleTask;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let _idle = IdleTask::<NoCustom>::builder()
///     .llm(EmptyLlm)
///     .system_prompt("You compute things.")
///     .build()
///     .await;
/// # }
/// ```
///
/// LLM 미설정 상태에서 build 시도 — *컴파일 에러* (typestate 강제):
///
/// ```compile_fail
/// use fug_loop::task::IdleTask;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// // llm 호출 안 함 → L = NoLlm → build 메서드 미존재.
/// let _idle = IdleTask::<NoCustom>::builder().build().await;
/// # }
/// ```
#[must_use = "IdleTaskBuilder 는 `build().await` 호출 전에는 idle handle 을 만들지 않습니다"]
pub struct IdleTaskBuilder<C: CustomMsg, L = NoLlm, K = SystemClock, P = NoPersister> {
    llm: L,
    tools: TaskToolRegistry,
    system_prompt: Option<String>,
    tool_gate: Option<Arc<dyn ToolGate>>,
    config: KernelConfig,
    clock: K,
    // `extractor: Arc<dyn Extractor<C>>` field 가 *C 를 struct field 에서 직접
    // 사용* → Rust unused-generic-param rule (E0392) 충족. θ-1 의
    // `_phantom: PhantomData<fn(C) -> C>` 는 chat-loop 패턴 차용 잔재였으나
    // (chat 은 extractor 부재라 진짜 필요했음) θ-2a 의 builder 진화 옆에서
    // *redundant 제거*.
    extractor: Arc<dyn Extractor<C>>,
    persister: P,
    session_id: Option<SessionId>,
    error_handler: Arc<dyn PersistErrorHandler>,
}

impl<C: CustomMsg> IdleTaskBuilder<C, NoLlm, SystemClock, NoPersister> {
    /// 기본 builder — `L = NoLlm`, `K = SystemClock`, extractor =
    /// `LastAssistantTextExtractor` (T-5 default), `P = NoPersister`, error_handler
    /// = `EprintlnHandler` (fug-kernel default).
    pub fn new() -> Self {
        Self {
            llm: NoLlm,
            tools: TaskToolRegistry::new(),
            system_prompt: None,
            tool_gate: None,
            config: KernelConfig::new(),
            clock: SystemClock,
            extractor: Arc::new(LastAssistantTextExtractor),
            persister: NoPersister,
            session_id: None,
            error_handler: default_handler(),
        }
    }
}

impl<C: CustomMsg> Default for IdleTaskBuilder<C, NoLlm, SystemClock, NoPersister> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: CustomMsg, L, K, P> IdleTaskBuilder<C, L, K, P> {
    /// LlmClient 를 설정. typestate 전이 — `L` 가 `NewL` 로 교체된 새 builder 반환.
    pub fn llm<NewL: LlmClient + Send + 'static>(
        self,
        llm: NewL,
    ) -> IdleTaskBuilder<C, NewL, K, P> {
        IdleTaskBuilder {
            llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            tool_gate: self.tool_gate,
            config: self.config,
            clock: self.clock,
            extractor: self.extractor,
            persister: self.persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
        }
    }

    /// Clock 을 설정. typestate 전이 — `K` 가 `NewK` 로 교체된 새 builder 반환.
    pub fn clock<NewK: Clock + Send + 'static>(
        self,
        clock: NewK,
    ) -> IdleTaskBuilder<C, L, NewK, P> {
        IdleTaskBuilder {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            tool_gate: self.tool_gate,
            config: self.config,
            clock,
            extractor: self.extractor,
            persister: self.persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
        }
    }

    /// Persister 를 설정 (θ-2a). typestate 전이 — `P` 가 `NewP` 로 교체된 새
    /// builder 반환. self 소비.
    ///
    /// `.session_id(...)` 와 *함께 호출 필수* — typed persister 에서 session_id
    /// 누락 시 `build_with_persister()` *runtime panic* (η-2c 디자인 결정 § 1
    /// 정합 — sub-typestate 미도입, learning surface 단순성 우선).
    ///
    /// `P = NoPersister` 보다 typed P 로 진입한 builder 는 `build_with_persister()`
    /// 만 호출 가능 (typed P 분기 의 build 자리). 기존 `build()` 는 `P = NoPersister`
    /// 분기 라 typed P 시 *impl 부재 컴파일 에러*.
    pub fn persister<NewP>(self, persister: NewP) -> IdleTaskBuilder<C, L, K, NewP> {
        IdleTaskBuilder {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            tool_gate: self.tool_gate,
            config: self.config,
            clock: self.clock,
            extractor: self.extractor,
            persister,
            session_id: self.session_id,
            error_handler: self.error_handler,
        }
    }

    /// SessionId 를 설정 (θ-2a). persister 와 함께 호출 (호출 순서 무관) — typed
    /// persister 에서 누락 시 build_with_persister panic.
    ///
    /// `P = NoPersister` 일 때 호출해도 *효과 없음* (routing task 가 사용 안 함).
    pub fn session_id(mut self, session_id: SessionId) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// PersistErrorHandler 를 설정 (θ-2a). default 는 fug-kernel 의
    /// `EprintlnHandler`. 구조화 로그 / TaskEvent-기반 핸들러로 *비파괴 교체*
    /// 진입점.
    pub fn persist_error_handler(mut self, handler: impl PersistErrorHandler + 'static) -> Self {
        self.error_handler = Arc::new(handler);
        self
    }

    /// TaskToolRegistry 를 설정 (default: empty).
    pub fn tools(mut self, tools: TaskToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    /// system_prompt 를 설정 (default: `None` — T-10 default 부재).
    pub fn system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(prompt.into());
        self
    }

    /// tool 호출 허용 여부를 정하는 [`ToolGate`] 를 설정 (default: 없음 = 모두 허용).
    pub fn tool_gate(mut self, gate: Arc<dyn ToolGate>) -> Self {
        self.tool_gate = Some(gate);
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

    /// custom extractor 설정 (default: `LastAssistantTextExtractor` — T-5).
    pub fn extractor<E: Extractor<C> + 'static>(mut self, extractor: E) -> Self {
        self.extractor = Arc::new(extractor);
        self
    }
}

/// 두 build impl 공통 본체에 전달되는 *consumed fields* (P 와 session_id 제외).
///
/// crate-private struct. `IdleTaskBuilder::into_parts(self) -> (BuildParts, P,
/// Option<SessionId>)` 로 추출 → typed persister 분기가 `(P, session_id)` 를
/// saver 로 흡수 → `assemble(parts, saver)` 호출. chat-loop 의 동일 패턴 차용.
struct BuildParts<C: CustomMsg, L, K> {
    llm: L,
    tools: TaskToolRegistry,
    system_prompt: Option<String>,
    tool_gate: Option<Arc<dyn ToolGate>>,
    config: KernelConfig,
    clock: K,
    extractor: Arc<dyn Extractor<C>>,
    error_handler: Arc<dyn PersistErrorHandler>,
}

impl<C, L, K, P> IdleTaskBuilder<C, L, K, P>
where
    C: CustomMsg,
{
    /// `self` 를 `(BuildParts, P, Option<SessionId>)` 로 분해 — `BuildParts` 는
    /// build 본체로, `(P, session_id)` 는 typed persister 분기가 saver 로 흡수.
    fn into_parts(self) -> (BuildParts<C, L, K>, P, Option<SessionId>) {
        let parts = BuildParts {
            llm: self.llm,
            tools: self.tools,
            system_prompt: self.system_prompt,
            tool_gate: self.tool_gate,
            config: self.config,
            clock: self.clock,
            extractor: self.extractor,
            error_handler: self.error_handler,
        };
        (parts, self.persister, self.session_id)
    }
}

/// `BuildParts` + saver 로 kernel actor spawn + routing task 조립 — 두 build impl
/// 공통 본체.
async fn assemble<C, L, K>(
    parts: BuildParts<C, L, K>,
    saver: Option<Arc<dyn CommitSaver<C>>>,
) -> IdleTask<C>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
{
    let active_handle = KernelHandle::builder::<C>()
        .config(parts.config)
        .spawn(
            TaskHooks {
                system_prompt: parts.system_prompt,
                tool_gate: parts.tool_gate,
            },
            parts.llm,
            parts.clock,
            parts.tools.into_inner(),
        )
        .ready()
        .await;

    let (events_tx, _events_rx) =
        broadcast::channel::<crate::task::event::TaskEvent<C>>(DEFAULT_TASK_EVENT_BUFFER);
    let (outcomes_tx, outcomes_rx) = mpsc::channel::<TaskOutcome<C>>(DEFAULT_TASK_OUTCOME_BUFFER);

    let routing_task = spawn_routing_task::<C>(
        KernelRoutingInputs {
            events: active_handle.events,
            commits: active_handle.commits,
            outcomes: active_handle.outcomes,
        },
        TaskRoutingOutputs {
            events_tx: events_tx.clone(),
            outcomes_tx,
        },
        parts.extractor.clone(),
        PersistenceHandlers {
            saver,
            error_handler: parts.error_handler,
        },
    );

    let task_channels = Arc::new(TaskChannels {
        events_tx,
        outcomes_rx: Mutex::new(outcomes_rx),
    });

    IdleTask::from_parts(
        active_handle.commands,
        active_handle.cancel,
        task_channels,
        Some(routing_task),
        parts.extractor,
    )
}

/// `P = NoPersister` 분기 — routing task 가 commits 드레인만 (θ-1 동작 보존).
impl<C, L, K> IdleTaskBuilder<C, L, K, NoPersister>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
{
    /// kernel actor spawn + ready barrier 통과 + routing task spawn → `IdleTask`.
    ///
    /// LlmClient 필수 bound (`L: LlmClient`) 가 *typestate 컴파일 강제* — `NoLlm`
    /// 상태에서는 본 메서드 *impl 자체 부재* (호출 시 compile error).
    pub async fn build(self) -> IdleTask<C> {
        let (parts, _persister, _session_id) = self.into_parts();
        assemble(parts, None).await
    }
}

/// `P: Persister<C>` 분기 — routing task 의 commits arm + events Closed 분기
/// drain 에서 *inline `save(...)` + 실패 시 `PersistErrorHandler::handle`*. θ-2a
/// 의 *heavy cleanup 정책 1차* (commit 5 의 drain-before-outcome 추가 시 *완전
/// 보장*).
///
/// `session_id` 누락 시 *runtime panic* — η-2c 디자인 결정 § 1 정합 (sub-typestate
/// 미도입, learning surface 단순성 우선).
impl<C, L, K, P> IdleTaskBuilder<C, L, K, P>
where
    C: CustomMsg,
    L: LlmClient + Send + 'static,
    K: Clock + Send + 'static,
    P: Persister<C> + Send + Sync + 'static,
{
    /// kernel actor spawn + ready barrier 통과 + routing task spawn (with
    /// persister wiring) → `IdleTask`.
    ///
    /// # Panics
    ///
    /// `.persister(...)` 호출 후 `.session_id(...)` 누락 시 *panic*. 의도: typed
    /// persister 의 *어느 session 에 쓸까* 정보 부재는 *프로그래머 오류*.
    pub async fn build_with_persister(self) -> IdleTask<C> {
        let (parts, persister, session_id) = self.into_parts();
        let session_id = session_id
            .expect("session_id 누락 — .persister(...) 호출 후 .session_id(SessionId(...)) 필수");
        let saver: Arc<dyn CommitSaver<C>> =
            Arc::new(PersisterCommitSaver::new(persister, session_id));
        assemble(parts, Some(saver)).await
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use fug_kernel::{EmptyLlm, MockClock};
    use fug_types::NoCustom;

    use super::*;

    #[rstest]
    #[tokio::test]
    async fn builder_with_llm_produces_idle_task() {
        // arrange + act — happy path: llm + clock 명시 후 build 컴파일 OK.
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .clock(MockClock)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_default_clock_uses_system_clock() {
        // arrange + act — clock 명시 안 함 → SystemClock default 유지.
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_chain_preserves_system_prompt() {
        // arrange — system_prompt 가 chain 결과에 박힘 (build 통과 자체로 신호).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .system_prompt("be precise")
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_with_default_extractor() {
        // arrange — extractor() 명시 안 함 → LastAssistantTextExtractor default.
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_with_custom_extractor() {
        // arrange — custom extractor 교체. build 컴파일 통과 + type 정합 검증.
        struct NeverExtract;
        impl Extractor<NoCustom> for NeverExtract {
            fn extract(
                &self,
                _transcript: &[fug_types::Committed<fug_types::AgentMessage<NoCustom>>],
            ) -> Option<String> {
                None
            }
        }

        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .extractor(NeverExtract)
            .build()
            .await;
    }

    #[rstest]
    fn system_clock_now_is_monotonic() {
        // arrange + act
        let a = SystemClock.now();
        let b = SystemClock.now();

        // assert — Instant::now() 는 monotonic 보장.
        assert!(b >= a);
    }

    // ─── θ-2a (FUG-34) builder typestate 진화 회귀 ─────────────────────

    use async_trait::async_trait;
    use fug_kernel::{PersistErrorHandler, Persister};
    use fug_types::{AgentMessage, Committed, SessionId};

    /// 단순 Dummy persister — typed P 분기 build_with_persister 통과 자리.
    struct DummyPersister;

    #[derive(Debug, thiserror::Error)]
    #[error("dummy never errors")]
    struct DummyErr;

    #[async_trait]
    impl Persister<NoCustom> for DummyPersister {
        type Error = DummyErr;

        async fn save(
            &self,
            _session_id: &SessionId,
            _commit: &Committed<AgentMessage<NoCustom>>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        async fn load_session(
            &self,
            _session_id: &SessionId,
        ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
            Ok(Vec::new())
        }
    }

    struct SilentHandler;

    impl PersistErrorHandler for SilentHandler {
        fn handle(&self, _error: &(dyn std::error::Error + Send + Sync)) {}
    }

    #[rstest]
    #[tokio::test]
    async fn builder_default_uses_new_defaults() {
        // arrange — Default::default() 가 new() 와 *동등* (Default impl 본체 회귀).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::default()
            .llm(EmptyLlm)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_with_persister_and_session_id_builds_via_typed_branch() {
        // arrange — typed P 분기 build_with_persister 통과 (happy path).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .persister(DummyPersister)
            .session_id(SessionId("s1".into()))
            .build_with_persister()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_session_id_before_persister_equivalent_to_after() {
        // Q5 — chain 호출 순서 (.session_id 먼저 vs .persister 먼저) 무관.
        // 둘 다 build_with_persister 통과.
        let _idle_a: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .session_id(SessionId("order_a".into()))
            .persister(DummyPersister)
            .build_with_persister()
            .await;
        let _idle_b: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .persister(DummyPersister)
            .session_id(SessionId("order_b".into()))
            .build_with_persister()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_config_setter_overrides_default_kernel_config() {
        // arrange — .config() chain setter 회귀 (production 코드 자리).
        let cfg = KernelConfig::new();
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .config(cfg)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_with_model_compiles_and_builds() {
        // FUG-48 — `.model(...)` 편의 chain setter 회귀 (signature + build 통과).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .model("claude-opus-4-7")
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_with_max_tokens_compiles_and_builds() {
        // FUG-48 — `.max_tokens(...)` 편의 chain setter 회귀 (model 평행 패턴).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .max_tokens(4096)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_config_then_model_chain_overrides_cfg_model() {
        // FUG-48 — `.config(cfg).model(m)` 공존 회귀: `.model()` 이 cfg.model 덮어 씌움.
        let mut cfg = KernelConfig::new();
        cfg.model = Some("from-config".into());
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .config(cfg)
            .model("override")
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_model_twice_compiles_and_builds() {
        // FUG-48 — `.model(m1).model(m2)` 두 번 호출 회귀 (마지막 값으로 재대입).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .model("first-model")
            .model("second-model")
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_tools_setter_replaces_default_registry() {
        // arrange — .tools() chain setter 회귀 (production 코드 자리).
        let tools = TaskToolRegistry::new();
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .tools(tools)
            .build()
            .await;
    }

    #[rstest]
    #[tokio::test]
    async fn builder_persist_error_handler_setter_compiles_and_builds() {
        // arrange — .persist_error_handler(...) chain 통과 (custom handler 주입 회귀).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .persist_error_handler(SilentHandler)
            .build()
            .await;
    }

    #[rstest]
    #[should_panic(expected = "session_id 누락")]
    #[tokio::test]
    async fn builder_with_persister_panics_without_session_id() {
        // Q4 — .persister(...) 호출 후 .session_id(...) 누락 시
        // build_with_persister() 가 *runtime panic* (η-2c 디자인 결정 § 1 정합).
        let _idle: IdleTask<NoCustom> = IdleTaskBuilder::<NoCustom>::new()
            .llm(EmptyLlm)
            .persister(DummyPersister)
            // .session_id(...) 의도적 누락
            .build_with_persister()
            .await;
    }
}
