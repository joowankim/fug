//! `ActiveChat<C>` typestate — *run 진행 중* 상태.
//!
//! events stream / steer / follow_up / abort 가능. `outcome(self).await` 가 *self
//! 소비* → `(RunOutcome<C>, IdleChat<C>)` 반환. 두 번째 outcome 호출 시도는
//! *use after move* 컴파일 에러.

use std::sync::{Arc, Mutex as StdMutex};

use async_stream::stream;
use futures::Stream;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use fug_kernel::{KernelCommand, RunOutcome};
use fug_types::{AgentMessage, Committed, CustomMsg, Partial};

use crate::chat::event::ChatEvent;
use crate::chat::idle::IdleChat;
use crate::chat::routing::ChatChannels;

/// chat-loop 의 *active typestate* — events 구독 / 명령 송신 / outcome 수령.
///
/// `events()` 는 `&self` 받아 여러 번 호출 가능 — 각 호출이 *독립 broadcast
/// subscriber* 생성. `outcome(self)` 가 self 소비 → 두 번째 호출 컴파일 차단.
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
/// let active = idle.start_with_text("hello").await;
/// let (_outcome, _idle) = active.outcome().await;
/// # }
/// ```
///
/// `outcome` 두 번 호출은 *use after move* 컴파일 에러:
///
/// ```compile_fail
/// use fug_loop::chat::IdleChat;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleChat::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let active = idle.start_with_text("hi").await;
/// let (_outcome1, _idle) = active.outcome().await;
/// let (_outcome2, _idle) = active.outcome().await; // active moved
/// # }
/// ```
#[must_use = "ActiveChat 를 drop 하면 outcome 수신 못 함 — `outcome().await` 호출 권장"]
pub struct ActiveChat<C: CustomMsg> {
    commands: mpsc::Sender<KernelCommand<C>>,
    cancel: CancellationToken,
    chat_channels: Arc<ChatChannels<C>>,
    routing_task: Option<JoinHandle<()>>,
    /// `IdleChat::start` 가 *commands.send 전에 subscribe* 한 receiver — run 의 첫
    /// 이벤트도 lossless 수신. 첫 `events()` 호출이 *take*, 후속 호출은 fresh
    /// subscribe (현재 position 부터).
    primary_receiver: StdMutex<Option<broadcast::Receiver<ChatEvent<C>>>>,
}

impl<C: CustomMsg> ActiveChat<C> {
    /// `IdleChat::start` 계열이 부르는 *crate-private* 조립 helper.
    pub(crate) fn from_parts(
        commands: mpsc::Sender<KernelCommand<C>>,
        cancel: CancellationToken,
        chat_channels: Arc<ChatChannels<C>>,
        routing_task: Option<JoinHandle<()>>,
        primary_receiver: broadcast::Receiver<ChatEvent<C>>,
    ) -> Self {
        Self {
            commands,
            cancel,
            chat_channels,
            routing_task,
            primary_receiver: StdMutex::new(Some(primary_receiver)),
        }
    }

    /// chat broadcast 의 stream — `ChatEvent::RunEnded` 도달 시 자연 종료
    /// (FUG-91 — 본래 `AgentEnd` 에서 break 했으나, routing 자리 `broadcast_run_ended`
    /// 가 `AgentEnd` *후* 자리 `RunEnded` broadcast 자리 → 본 generator 자리 break
    /// 자리 `RunEnded` 자리 receive 부재 자리 → FUG-86 의 Notice 표시 회귀.
    /// `RunEnded` 자리 break trigger 자리 교체 자리 두 event 자리 모두 stream
    /// 자리 yield 자리 subscriber 자리 `Stop` 분류 자리 표시 자리 확보).
    ///
    /// **첫 호출**: `IdleChat::start` 가 *commands.send 전에 subscribe* 한 *primary
    /// receiver* 를 take — *run 의 첫 이벤트부터 lossless* 수신 보장 (subscribe race
    /// 회피).
    ///
    /// **후속 호출**: fresh subscriber 발급 (호출 시점 position 부터). UI 측의
    /// 다중 view 동시 구독 시나리오 지원. `&self` 라 lock 만 잠시 잡고 즉시 해제.
    ///
    /// broadcast lag 시 silent skip (η-1 buffer 1024 라 정상 흐름 미발생).
    pub fn events(&self) -> impl Stream<Item = ChatEvent<C>> + Send + 'static {
        let mut rx = {
            // poisoned mutex 는 *발생 시* fallback subscribe 로 graceful degrade.
            let take_primary = self
                .primary_receiver
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            match take_primary {
                Some(receiver) => receiver,
                None => self.chat_channels.events_tx.subscribe(),
            }
        };
        stream! {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let is_end = matches!(ev, ChatEvent::RunEnded { .. });
                        yield ev;
                        if is_end {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    /// 진행 중 turn boundary 에 메시지 injection.
    ///
    /// # Errors
    ///
    /// `SteerError::ChannelClosed` — kernel commands receiver drop = actor 죽음.
    /// 정상 흐름 미발생 (shutdown 이후 호출 시점에만 발생).
    pub async fn steer(&self, message: Committed<AgentMessage<C>>) -> Result<(), SteerError> {
        self.commands
            .send(KernelCommand::Steer { message })
            .await
            .map_err(|_| SteerError::ChannelClosed)
    }

    /// `steer` 의 text 친화 alias.
    pub async fn steer_text(&self, text: impl Into<String>) -> Result<(), SteerError> {
        let msg = Partial(AgentMessage::<C>::User(text.into())).commit();
        self.steer(msg).await
    }

    /// Soft stop 후 follow-up queue 에 enqueue.
    ///
    /// # Errors
    ///
    /// `FollowUpError::ChannelClosed` — kernel commands receiver drop.
    pub async fn follow_up(
        &self,
        message: Committed<AgentMessage<C>>,
    ) -> Result<(), FollowUpError> {
        self.commands
            .send(KernelCommand::FollowUp { message })
            .await
            .map_err(|_| FollowUpError::ChannelClosed)
    }

    /// `follow_up` 의 text 친화 alias.
    pub async fn follow_up_text(&self, text: impl Into<String>) -> Result<(), FollowUpError> {
        let msg = Partial(AgentMessage::<C>::User(text.into())).commit();
        self.follow_up(msg).await
    }

    /// abort 신호 — `CancellationToken::cancel()` 즉시 발동 (비차단).
    pub fn abort(&self) {
        self.cancel.cancel();
    }

    /// `RunOutcome<C>` 수령 + `IdleChat<C>` 복귀.
    ///
    /// `self` 소비 → 두 번째 호출 컴파일 차단. internal field (commands / cancel
    /// / chat_channels / routing_task) 는 새 IdleChat 으로 *재사용 이동* — actor
    /// / routing task 재spawn 안 함.
    ///
    /// # Panics
    ///
    /// kernel actor 가 *outcome 발화 없이* 종료된 경우 panic — *I7 outcome
    /// invariant* (run 당 1 outcome) 위반. 정상 흐름 (kernel 의 Stop variant
    /// 어떤 것이든 outcome 발화) 에서는 발생하지 않음.
    pub async fn outcome(self) -> (RunOutcome<C>, IdleChat<C>) {
        let outcome = {
            let mut rx = self.chat_channels.outcomes_rx.lock().await;
            rx.recv()
                .await
                .expect("kernel emits 1 outcome per run — invariant")
        };
        let idle = IdleChat::from_parts(
            self.commands,
            self.cancel,
            self.chat_channels,
            self.routing_task,
        );
        (outcome, idle)
    }
}

/// `steer` 의 *외부 표면 에러* — kernel commands receiver drop 시 발생.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SteerError {
    /// kernel actor 가 이미 shutdown 됨.
    #[error("chat: steer channel closed (kernel actor shutdown)")]
    ChannelClosed,
}

/// `follow_up` 의 *외부 표면 에러* — kernel commands receiver drop 시 발생.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FollowUpError {
    /// kernel actor 가 이미 shutdown 됨.
    #[error("chat: follow_up channel closed (kernel actor shutdown)")]
    ChannelClosed,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    #[rstest]
    fn steer_error_display_mentions_channel_closed() {
        // arrange + act
        let msg = format!("{}", super::SteerError::ChannelClosed);

        // assert
        assert!(msg.contains("steer"));
        assert!(msg.contains("closed"));
    }

    #[rstest]
    fn follow_up_error_display_mentions_channel_closed() {
        // arrange + act
        let msg = format!("{}", super::FollowUpError::ChannelClosed);

        // assert
        assert!(msg.contains("follow_up"));
        assert!(msg.contains("closed"));
    }
}
