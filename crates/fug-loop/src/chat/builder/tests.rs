//! `IdleChatBuilder` 단위 테스트 — typestate 전이 컴파일 + build 정상 진행 +
//! η-2c persister/session_id panic 검증.

use async_trait::async_trait;
use futures::StreamExt;
use rstest::rstest;

use fug_kernel::{EmptyLlm, HookCtx, KernelConfig, MockClock, Persister, ToolCallView};
use fug_types::{
    AgentMessage, AssistantMessage, BlockReason, Committed, CustomMsg, MessageId, NoCustom,
    Partial, SessionId, Stop,
};

use crate::chat::behavior::ChatBehavior;
use crate::chat::builder::{IdleChatBuilder, SystemClock};
use crate::chat::event::ChatEvent;
use crate::chat::idle::IdleChat;

use fug_kernel::{Clock, PersistErrorHandler};

#[rstest]
#[tokio::test]
async fn builder_with_llm_produces_idle_chat() {
    // arrange + act — happy path: llm + clock 명시 후 build 컴파일 OK.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .clock(MockClock)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_default_clock_uses_system_clock() {
    // arrange + act — clock 명시 안 함 → SystemClock default 유지.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_chain_preserves_system_prompt() {
    // arrange — system_prompt 가 chain 결과에 박힘 (build 통과 자체로 신호).
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .system_prompt("be concise")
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

// behavior typestate 전이 + max_turns setter.

struct DenyAllTools;

#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for DenyAllTools {
    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        Some(BlockReason::UserDenied)
    }
}

#[rstest]
#[tokio::test]
async fn builder_with_custom_behavior_compiles_and_builds() {
    // arrange + act — typestate 전이 B: DefaultChatBehavior → DenyAllTools.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .behavior(DenyAllTools)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_with_max_turns_compiles_and_builds() {
    // arrange + act
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .max_turns(20)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_with_model_compiles_and_builds() {
    // FUG-48 — `.model(...)` 편의 chain setter 회귀 (signature compile + build 통과).
    // arrange + act
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .model("claude-opus-4-7")
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_with_max_tokens_compiles_and_builds() {
    // FUG-48 — `.max_tokens(...)` 편의 chain setter 회귀 (model 평행 패턴).
    // arrange + act
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .max_tokens(4096)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_config_then_model_chain_overrides_cfg_model() {
    // FUG-48 — `.config(cfg).model(m)` 공존 회귀: `.model()` 이 cfg.model 덮어 씌움.
    // arrange — cfg.model 명시 + 이후 `.model("override")` chain.
    let mut cfg = KernelConfig::new();
    cfg.model = Some("from-config".into());

    // act
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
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
    // arrange + act
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .model("first-model")
        .model("second-model")
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_behavior_and_max_turns_order_independent_forward() {
    // arrange + act — .behavior(...).max_turns(...) 순서.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .behavior(DenyAllTools)
        .max_turns(20)
        .build()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_behavior_and_max_turns_order_independent_reverse() {
    // arrange + act — .max_turns(...).behavior(...) 역순. behavior 가 typestate
    // 전이 시점에 max_turns 필드도 carry over → build 통과.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .max_turns(20)
        .behavior(DenyAllTools)
        .build()
        .await;
}

// Persister typestate 전이 + session_id setter + build_with_persister.

/// In-memory persister — typestate 전이 컴파일 확인용.
struct InMemoryPersister;

#[derive(Debug)]
struct InMemoryError;

impl std::fmt::Display for InMemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("in-memory never errors")
    }
}

impl std::error::Error for InMemoryError {}

#[async_trait]
impl Persister<NoCustom> for InMemoryPersister {
    type Error = InMemoryError;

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

#[rstest]
#[tokio::test]
async fn builder_with_persister_and_session_id_builds_with_persister() {
    // arrange + act — typestate 전이 P: NoPersister → InMemoryPersister.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .persister(InMemoryPersister)
        .session_id(SessionId("s_1".into()))
        .build_with_persister()
        .await;
}

#[rstest]
#[should_panic(expected = "session_id 누락")]
#[tokio::test]
async fn builder_with_persister_missing_session_id_panics() {
    // arrange + act + assert — .persister(...) 후 .session_id 누락 → build_with_persister panic.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .persister(InMemoryPersister)
        .build_with_persister()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_persister_and_session_id_order_independent() {
    // arrange + act — .session_id(...).persister(...) 역순도 정상 동작.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .session_id(SessionId("s_1".into()))
        .persister(InMemoryPersister)
        .build_with_persister()
        .await;
}

#[rstest]
#[tokio::test]
async fn builder_default_equivalent_to_new() {
    // arrange + act — Default::default() 가 new() 와 동등.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::default()
        .llm(EmptyLlm)
        .build()
        .await;
}

struct SilentHandler;
impl PersistErrorHandler for SilentHandler {
    fn handle(&self, _error: &(dyn std::error::Error + Send + Sync)) {}
}

#[rstest]
#[tokio::test]
async fn builder_persist_error_handler_setter_compiles_and_builds() {
    // arrange + act — .persist_error_handler(...) chain 통과.
    let _idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .persist_error_handler(SilentHandler)
        .build()
        .await;
}

// FUG-93 — preload_transcript path: spawn-time actor state.transcript 주입.

/// `RunEnded` 자리까지 events drain — 시그널 자리 첫 `Stop` 반환.
async fn drain_until_run_ended(active: crate::chat::active::ActiveChat<NoCustom>) -> Stop {
    let mut events = Box::pin(active.events());
    while let Some(ev) = events.next().await {
        if let ChatEvent::RunEnded { stop } = ev {
            return stop;
        }
    }
    panic!("RunEnded not observed");
}

#[rstest]
#[tokio::test]
async fn builder_preload_transcript_with_user_last_then_resume_transitions_to_active() {
    // FUG-93: file-backed resume happy path — preload(User) 후 resume() 자리 actor
    // state.transcript.last() = User → setup 자리 Ok(()) → A2 진입.
    // arrange — preload 의 last = User 자리 (Resume 검증 PASS).
    let prior = Partial(AgentMessage::<NoCustom>::User("prev".into())).commit();
    let idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .preload_transcript(vec![prior])
        .build()
        .await;

    // act — resume 호출. EmptyLlm 자리 turn 진입 후 자연 종료 — InvalidResume 부재
    // 자리 (Resume 검증 PASS) 만 명제. 정확한 Stop variant 자리는 EmptyLlm 동작
    // 의존이라 무관심 — *not InvalidResume* 자리만 박는다.
    let active = idle.resume().await;
    let stop = drain_until_run_ended(active).await;

    // assert
    assert!(
        !matches!(stop, Stop::InvalidResume),
        "preload(User) 자리 Resume 검증 PASS 기대 — InvalidResume 도달은 회귀. got: {stop:?}"
    );
}

#[rstest]
#[tokio::test]
async fn builder_preload_transcript_empty_then_resume_yields_invalid_resume() {
    // FUG-93: --resume <id> + jsonl 부재 / empty session 자리. preload 빈 Vec 자리
    // actor state.transcript = 빈 상태 → setup 자리 transcript.last() = None →
    // Stop::InvalidResume 자연 흐름. 본 case 자리 회귀 catch.
    // arrange — preload 빈 Vec.
    let idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .preload_transcript(Vec::new())
        .build()
        .await;

    // act
    let active = idle.resume().await;
    let stop = drain_until_run_ended(active).await;

    // assert
    assert!(
        matches!(stop, Stop::InvalidResume),
        "preload 빈 Vec 자리 Resume → InvalidResume 기대. got: {stop:?}"
    );
}

#[rstest]
#[tokio::test]
async fn builder_preload_transcript_with_assistant_last_then_resume_yields_resume_idle() {
    // FUG-95: 대화 자연 종료 (마지막 = Assistant + EndTurn) 후 --resume 진입
    // 자리. preload(User + Assistant) 후 resume() → actor state.transcript.last()
    // = Assistant → setup 자리 Stop::ResumeIdle 자연 흐름 (FUG-95 의미 분리).
    // *진짜 invalid* (InvalidResume) 와 구분되는 케이스 — 정상 시나리오.
    // arrange — preload last = Assistant.
    let prior_user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    let prior_assistant = Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
        id: MessageId("m_1".into()),
        content: Vec::new(),
        stop_reason: None,
        usage: None,
    }))
    .commit();
    let idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .preload_transcript(vec![prior_user, prior_assistant])
        .build()
        .await;

    // act
    let active = idle.resume().await;
    let stop = drain_until_run_ended(active).await;

    // assert
    assert!(
        matches!(stop, Stop::ResumeIdle),
        "preload(last = Assistant) 자리 Resume → ResumeIdle 기대 (FUG-95). got: {stop:?}"
    );
}

#[rstest]
#[tokio::test]
async fn builder_preload_transcript_default_empty_matches_resume_baseline() {
    // FUG-93: .preload_transcript(...) 호출 부재 자리 default 빈 Vec — 기존 builder
    // 흐름 회귀 부재. 즉 preload 미호출 + resume() → InvalidResume (기존 의미 보존).
    // arrange — preload 미호출.
    let idle: IdleChat<NoCustom> = IdleChatBuilder::<NoCustom>::new()
        .llm(EmptyLlm)
        .build()
        .await;

    // act
    let active = idle.resume().await;
    let stop = drain_until_run_ended(active).await;

    // assert
    assert!(
        matches!(stop, Stop::InvalidResume),
        "preload 미호출 자리 default 빈 Vec → Resume → InvalidResume 기대. got: {stop:?}"
    );
}
