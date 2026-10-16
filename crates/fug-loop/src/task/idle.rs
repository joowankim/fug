//! `IdleTask<C>` typestate — *run 시작 가능* 상태.
//!
//! `start` / `start_with_text` 가 *self 소비* (move) → `ActiveTask<C>` 반환.
//! 두 번째 호출 시도는 *use after move* 컴파일 에러 (E0382) — I1 single-flight
//! 컴파일 강제.
//!
//! `shutdown(mut self)` 도 self 소비 — 두 번 호출 컴파일 차단.
//!
//! chat-loop (η-1) 와의 차이:
//! - `resume()` *미제공* (T-2 — per-run 모델). `KernelCommand::Resume` 자체를
//!   task-loop 표면에 노출 안 함.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use fug_kernel::{KernelCommand, ShutdownKind};
use fug_types::{AgentMessage, Committed, CustomMsg, Partial};

use crate::task::active::ActiveTask;
use crate::task::builder::IdleTaskBuilder;
use crate::task::extractor::Extractor;
use crate::task::routing::TaskChannels;

/// task-loop 의 *idle typestate* — 새 run 시작 / shutdown 가능. *no resume* (T-2).
///
/// `start` 계열 메서드가 *self 소비* → `ActiveTask<C>` 반환. 다음 idle 상태는
/// `ActiveTask::outcome(self).await` 가 반환하는 `IdleTask<C>` — 같은 actor /
/// channels / routing task 재사용 (재spawn 안 함).
///
/// # 예시
///
/// ```rust,no_run
/// use fug_loop::task::IdleTask;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleTask::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let _active = idle.start_with_text("compute X").await;
/// # }
/// ```
///
/// `start` 두 번 호출은 *use after move* 컴파일 에러:
///
/// ```compile_fail
/// use fug_loop::task::IdleTask;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleTask::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let _active1 = idle.start_with_text("first").await;
/// let _active2 = idle.start_with_text("second").await; // idle moved
/// # }
/// ```
#[must_use = "IdleTask 를 drop 하면 kernel actor 가 shutdown 됩니다 — 명시 `shutdown().await` 권장"]
pub struct IdleTask<C: CustomMsg> {
    pub(crate) commands: mpsc::Sender<KernelCommand<C>>,
    pub(crate) cancel: CancellationToken,
    pub(crate) task_channels: Arc<TaskChannels<C>>,
    pub(crate) routing_task: Option<JoinHandle<()>>,
    pub(crate) extractor: Arc<dyn Extractor<C>>,
}

impl<C: CustomMsg> IdleTask<C> {
    /// `IdleTaskBuilder` 생성 — typestate `L = NoLlm`, `K = SystemClock` 으로 시작.
    pub fn builder() -> IdleTaskBuilder<C> {
        IdleTaskBuilder::new()
    }

    /// builder / `ActiveTask::outcome` 가 부르는 *crate-private* 조립 helper.
    pub(crate) fn from_parts(
        commands: mpsc::Sender<KernelCommand<C>>,
        cancel: CancellationToken,
        task_channels: Arc<TaskChannels<C>>,
        routing_task: Option<JoinHandle<()>>,
        extractor: Arc<dyn Extractor<C>>,
    ) -> Self {
        Self {
            commands,
            cancel,
            task_channels,
            routing_task,
            extractor,
        }
    }

    /// 새 run 시작 — prompts 가 A1 setup 의 초기 pending 으로 들어감.
    ///
    /// `self` 소비 → `ActiveTask<C>` 반환. 두 번째 start 호출은 컴파일 차단.
    ///
    /// **race-free events**: commands.send *전* 에 task events broadcast subscribe
    /// → kernel actor 가 첫 이벤트 발화 시점에 *반드시 subscriber 존재* → lossless.
    /// 그 receiver 를 `ActiveTask::events()` 가 take.
    ///
    /// # Panics
    ///
    /// kernel actor 가 이미 shutdown 된 상태에서 호출 시 panic — *I7 ready barrier
    /// invariant 위반*. 정상 흐름 (builder 통과 후 첫 호출) 에서는 발생하지 않음.
    pub async fn start(self, prompts: Vec<Committed<AgentMessage<C>>>) -> ActiveTask<C> {
        self.dispatch(KernelCommand::Start { prompts }).await
    }

    /// text 한 줄의 user message 로 새 run 시작 — task 친화 alias.
    ///
    /// # Panics
    ///
    /// `start` 와 동일 — kernel actor invariant 위반 시 panic.
    pub async fn start_with_text(self, text: impl Into<String>) -> ActiveTask<C> {
        let msg = Partial(AgentMessage::<C>::User(text.into())).commit();
        self.start(vec![msg]).await
    }

    /// run 시작 명령 공통 dispatch — primary_receiver subscribe → commands.send →
    /// `ActiveTask` 조립.
    async fn dispatch(self, command: KernelCommand<C>) -> ActiveTask<C> {
        let primary_receiver = self.task_channels.events_tx.subscribe();
        self.commands
            .send(command)
            .await
            .expect("kernel actor alive — invariant");
        ActiveTask::from_parts(
            self.commands,
            self.cancel,
            self.task_channels,
            self.routing_task,
            self.extractor,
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
    async fn idle_task_start_with_text_transitions_to_active() {
        // arrange
        let idle: IdleTask<NoCustom> = IdleTask::builder().llm(EmptyLlm).build().await;

        // act — start_with_text 가 self 소비 + ActiveTask 반환.
        let _active = idle.start_with_text("compute X").await;
    }

    #[rstest]
    #[tokio::test]
    async fn idle_task_start_with_explicit_prompts_transitions_to_active() {
        // arrange
        let idle: IdleTask<NoCustom> = IdleTask::builder().llm(EmptyLlm).build().await;
        let prompts = vec![Partial(AgentMessage::<NoCustom>::User("compute X".into())).commit()];

        // act
        let _active = idle.start(prompts).await;
    }

    #[rstest]
    #[tokio::test]
    async fn idle_task_shutdown_consumes_self() {
        // arrange
        let idle: IdleTask<NoCustom> = IdleTask::builder().llm(EmptyLlm).build().await;

        // act — shutdown 이 self 소비 (move).
        idle.shutdown().await;
    }
}
