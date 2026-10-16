//! `IdleChat<C>` typestate — *run 시작 가능* 상태.
//!
//! `start` / `start_with_text` / `resume` 가 *self 소비* (move) → `ActiveChat<C>`
//! 반환. 두 번째 호출 시도는 *use after move* 컴파일 에러 (E0382) — I1
//! single-flight 컴파일 강제.
//!
//! `shutdown(mut self)` 도 self 소비 — 두 번 호출 컴파일 차단.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use fug_kernel::{KernelCommand, Persister, ShutdownKind};
use fug_types::{AgentMessage, Committed, CustomMsg, Partial, SessionId};

use crate::chat::active::ActiveChat;
use crate::chat::builder::IdleChatBuilder;
use crate::chat::routing::ChatChannels;

/// chat-loop 의 *idle typestate* — 새 run 시작 / shutdown 가능.
///
/// `start` 계열 메서드가 *self 소비* → `ActiveChat<C>` 반환. 다음 idle 상태는
/// `ActiveChat::outcome(self).await` 가 반환하는 `IdleChat<C>` — 같은 actor /
/// channels / routing task 재사용 (재spawn 안 함).
///
/// # 예시
///
/// ```rust,no_run
/// use fug_loop::chat::IdleChat;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleChat::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let _active = idle.start_with_text("hello").await;
/// # }
/// ```
///
/// `start` 두 번 호출은 *use after move* 컴파일 에러:
///
/// ```compile_fail
/// use fug_loop::chat::IdleChat;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleChat::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let _active1 = idle.start_with_text("first").await;
/// let _active2 = idle.start_with_text("second").await; // idle moved
/// # }
/// ```
#[must_use = "IdleChat 를 drop 하면 kernel actor 가 shutdown 됩니다 — 명시 `shutdown().await` 권장"]
pub struct IdleChat<C: CustomMsg> {
    pub(crate) commands: mpsc::Sender<KernelCommand<C>>,
    pub(crate) cancel: CancellationToken,
    pub(crate) chat_channels: Arc<ChatChannels<C>>,
    pub(crate) routing_task: Option<JoinHandle<()>>,
}

impl<C: CustomMsg> IdleChat<C> {
    /// `IdleChatBuilder` 생성 — typestate `L = NoLlm`, `K = SystemClock`,
    /// `B = DefaultChatBehavior`, `P = NoPersister` 으로 시작.
    pub fn builder() -> IdleChatBuilder<C> {
        IdleChatBuilder::new()
    }

    /// **η-2c**: 디스크 (또는 임의 Persister) 에 저장된 session 의 transcript 를
    /// 로드 — *file-backed resume* 의 진입점.
    ///
    /// 반환된 `Vec<Committed<AgentMessage<C>>>` 를 builder 의
    /// `preload_transcript(...)` 로 흘려 kernel actor `state.transcript` 사전
    /// 주입 — 그 후 follow-up user 입력 자리 `start_with_text(...)` 또는 이전
    /// transcript 의 last() 가 User / ToolResult 자리는 `resume()` 호출:
    ///
    /// ```text
    /// // 1. session 의 이전 transcript 로드.
    /// let prior =
    ///     IdleChat::<NoCustom>::load_session_for_resume(&persister, &session).await?;
    /// // 2. 같은 persister + session_id 로 빌더 구성, preload_transcript 로 주입.
    /// let idle = IdleChat::<NoCustom>::builder()
    ///     .llm(EmptyLlm)
    ///     .persister(persister)
    ///     .session_id(session.clone())
    ///     .preload_transcript(prior)
    ///     .build_with_persister().await;
    /// // 3. 새 user 입력 자리 start_with_text — preload 위에 새 turn pending.
    /// let _active = idle.start_with_text("follow-up").await;
    /// ```
    ///
    /// 실 e2e flow 는 `crates/fug-loop/tests/chat_persistence_resume.rs` +
    /// FUG-93 회귀 자리 `chat_resume_preload_no_duplicate.rs` 통합 테스트 참조.
    /// 본 doctest 는 *시그니처 형태만* — `fug-jsonl-persister` 같은 concrete
    /// adapter 가 chat-loop 의 *직접 의존* 이 아니라서 (Adapter layer 경계,
    /// ground-truth § 4) 실 호출 예시는 별 파일.
    ///
    /// 기존 `IdleChat::resume()` (kernel `Resume` 명령) 와는 *역할 분담* — 본
    /// helper 는 *Persister → transcript Vec* 변환만. *file-backed resume* 의
    /// kernel 자리 진입 path 는 (FUG-93 결정):
    /// - `preload_transcript(prior).build_with_persister()` 가 spawn-time 자리
    ///   actor `state.transcript` 사전 주입.
    /// - `resume()` 또는 `start_with_text(new_user)` 호출이 turn 진입.
    ///
    /// 본 fix 이전 자리 권장 path 였던 `start(prior)` 자리는 *prior 의 각 commit
    /// 을 다시 발화* → jsonl 동일 id 중복 append (FUG-93 결함). 진화된 path 자리
    /// preload 자리 *spawn 시 inject* 라 commits 채널 통과 부재 — jsonl 변경 0.
    pub async fn load_session_for_resume<P: Persister<C>>(
        persister: &P,
        session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<C>>>, P::Error> {
        persister.load_session(session_id).await
    }

    /// builder / `ActiveChat::outcome` 가 부르는 *crate-private* 조립 helper.
    pub(crate) fn from_parts(
        commands: mpsc::Sender<KernelCommand<C>>,
        cancel: CancellationToken,
        chat_channels: Arc<ChatChannels<C>>,
        routing_task: Option<JoinHandle<()>>,
    ) -> Self {
        Self {
            commands,
            cancel,
            chat_channels,
            routing_task,
        }
    }

    /// 새 run 시작 — prompts 가 A1 setup 의 초기 pending 으로 들어감.
    ///
    /// `self` 소비 → `ActiveChat<C>` 반환. 두 번째 start 호출은 컴파일 차단.
    ///
    /// **race-free events**: commands.send *전* 에 chat events broadcast subscribe
    /// → kernel actor 가 첫 이벤트 발화 시점에 *반드시 subscriber 존재* → lossless.
    /// 그 receiver 를 `ActiveChat::events()` 가 take.
    ///
    /// # Panics
    ///
    /// kernel actor 가 이미 shutdown 된 상태에서 호출 시 panic — *I7 ready barrier
    /// invariant 위반*. 정상 흐름 (builder 통과 후 첫 호출) 에서는 발생하지 않음.
    pub async fn start(self, prompts: Vec<Committed<AgentMessage<C>>>) -> ActiveChat<C> {
        self.dispatch(KernelCommand::Start { prompts }).await
    }

    /// text 한 줄의 user message 로 새 run 시작 — chat 친화 alias.
    ///
    /// # Panics
    ///
    /// `start` 와 동일 — kernel actor invariant 위반 시 panic.
    pub async fn start_with_text(self, text: impl Into<String>) -> ActiveChat<C> {
        let msg = Partial(AgentMessage::<C>::User(text.into())).commit();
        self.start(vec![msg]).await
    }

    /// 직전 transcript 이어받기 — kernel `Resume` 명령. race-free events 동일.
    ///
    /// kernel actor `state.transcript.last()` 분기:
    /// - `User` / `ToolResult`: 정상 turn 진입 (`Ok(())`).
    /// - `Assistant`: `Stop::ResumeIdle` (FUG-95) — *대화 자연 종료 후 재개*
    ///   자리. silent (사용자 새 입력 시 새 run 자연 진입).
    /// - 빈 transcript 또는 다른 variant: `Stop::InvalidResume` — 진짜 invalid
    ///   (session-id 오타 / jsonl 손상). Error 알림.
    ///
    /// *file-backed resume* 자리 (FUG-93): builder 자리
    /// [`IdleChatBuilder::preload_transcript`](crate::chat::builder::IdleChatBuilder::preload_transcript)
    /// 가 spawn-time 자리 actor `state.transcript` 사전 주입 → 본 메서드 호출
    /// 자리 *디스크 로드된 transcript 의 last()* 검증. `User` / `ToolResult` last
    /// 자리 정상 turn 진입.
    ///
    /// # Panics
    ///
    /// `start` 와 동일 — kernel actor invariant 위반 시 panic.
    pub async fn resume(self) -> ActiveChat<C> {
        self.dispatch(KernelCommand::Resume).await
    }

    /// run 시작 명령 공통 dispatch — primary_receiver subscribe → commands.send →
    /// `ActiveChat` 조립. `start` / `resume` 의 KernelCommand variant 만 다름.
    async fn dispatch(self, command: KernelCommand<C>) -> ActiveChat<C> {
        let primary_receiver = self.chat_channels.events_tx.subscribe();
        self.commands
            .send(command)
            .await
            .expect("kernel actor alive — invariant");
        ActiveChat::from_parts(
            self.commands,
            self.cancel,
            self.chat_channels,
            self.routing_task,
            primary_receiver,
        )
    }

    /// 명시 종료 — `Shutdown { Graceful }` 송신 + ack 대기 + routing task join.
    ///
    /// `self` 소비. Drop 으로도 actor 가 자연 종료 (commands sender drop → kernel
    /// 의 commands receiver close) 되지만 *명시 호출* 이 ack 대기 + routing task
    /// join 으로 *완전 종료* 보장.
    pub async fn shutdown(mut self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        let _ = self
            .commands
            .send(KernelCommand::Shutdown {
                kind: ShutdownKind::Graceful,
                ack: ack_tx,
            })
            .await;
        let _ = ack_rx.await;
        if let Some(handle) = self.routing_task.take() {
            let _ = handle.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use fug_kernel::EmptyLlm;
    use fug_types::NoCustom;

    use super::*;

    #[rstest]
    #[tokio::test]
    async fn idle_chat_start_with_text_transitions_to_active() {
        // arrange
        let idle: IdleChat<NoCustom> = IdleChat::builder().llm(EmptyLlm).build().await;

        // act — start_with_text 가 self 소비 + ActiveChat 반환.
        let _active = idle.start_with_text("hello").await;
    }

    #[rstest]
    #[tokio::test]
    async fn idle_chat_start_with_explicit_prompts_transitions_to_active() {
        // arrange
        let idle: IdleChat<NoCustom> = IdleChat::builder().llm(EmptyLlm).build().await;
        let prompts = vec![Partial(AgentMessage::<NoCustom>::User("hi".into())).commit()];

        // act
        let _active = idle.start(prompts).await;
    }

    #[rstest]
    #[tokio::test]
    async fn idle_chat_resume_transitions_to_active() {
        // arrange
        let idle: IdleChat<NoCustom> = IdleChat::builder().llm(EmptyLlm).build().await;

        // act — resume 도 self 소비.
        let _active = idle.resume().await;
    }

    #[rstest]
    #[tokio::test]
    async fn idle_chat_shutdown_consumes_self() {
        // arrange
        let idle: IdleChat<NoCustom> = IdleChat::builder().llm(EmptyLlm).build().await;

        // act — shutdown 이 self 소비 (move).
        idle.shutdown().await;
    }
}
