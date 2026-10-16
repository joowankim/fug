//! `ActiveTask<C>` typestate — *run 진행 중* 상태.
//!
//! events stream / abort 가능. `outcome(self).await` 가 *self 소비* →
//! `(TaskOutcome<C>, IdleTask<C>)` 반환. 두 번째 outcome 호출 시도는 *use after
//! move* 컴파일 에러.
//!
//! chat-loop (η-1) 와의 차이:
//! - `steer` / `steer_text` / `follow_up` / `follow_up_text` *미제공* (T-3 —
//!   cancellation-first 정책). batch / 자동화 환경에서 mid-stream message
//!   injection 요구가 희박, `abort()` + 새 run 패턴이 더 명확.
//! - `SteerError` / `FollowUpError` *부재* — 표면 자체 미존재.
//! - `outcome` 반환 type 이 `(TaskOutcome<C>, IdleTask<C>)` (chat 의 `RunOutcome`
//!   대신 *합성 outcome*).

use std::sync::{Arc, Mutex as StdMutex};

use async_stream::stream;
use futures::Stream;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use fug_kernel::KernelCommand;
use fug_types::CustomMsg;

use crate::task::event::TaskEvent;
use crate::task::extractor::Extractor;
use crate::task::idle::IdleTask;
use crate::task::outcome::TaskOutcome;
use crate::task::routing::TaskChannels;

/// task-loop 의 *active typestate* — events 구독 / abort / outcome 수령.
///
/// `events()` 는 `&self` 받아 여러 번 호출 가능 — 각 호출이 *독립 broadcast
/// subscriber* 생성. `outcome(self)` 가 self 소비 → 두 번째 호출 컴파일 차단.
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
/// let active = idle.start_with_text("compute X").await;
/// let (outcome, _idle) = active.outcome().await;
/// let _ = outcome.extracted; // Extractor 결과 접근
/// # }
/// ```
///
/// `outcome` 두 번 호출은 *use after move* 컴파일 에러:
///
/// ```compile_fail
/// use fug_loop::task::IdleTask;
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let idle = IdleTask::<NoCustom>::builder().llm(EmptyLlm).build().await;
/// let active = idle.start_with_text("compute X").await;
/// let (_outcome1, _idle) = active.outcome().await;
/// let (_outcome2, _idle) = active.outcome().await; // active moved
/// # }
/// ```
#[must_use = "ActiveTask 를 drop 하면 outcome 수신 못 함 — `outcome().await` 호출 권장"]
pub struct ActiveTask<C: CustomMsg> {
    #[allow(dead_code)] // T-3: steer/follow_up 미제공이라 commands 는 outcome 합류 후 IdleTask 로 전달.
    commands: mpsc::Sender<KernelCommand<C>>,
    cancel: CancellationToken,
    task_channels: Arc<TaskChannels<C>>,
    routing_task: Option<JoinHandle<()>>,
    extractor: Arc<dyn Extractor<C>>,
    /// `IdleTask::start` 가 *commands.send 전에 subscribe* 한 receiver — run 의 첫
    /// 이벤트도 lossless 수신. 첫 `events()` 호출이 *take*, 후속 호출은 fresh
    /// subscribe (현재 position 부터).
    primary_receiver: StdMutex<Option<broadcast::Receiver<TaskEvent<C>>>>,
}

impl<C: CustomMsg> ActiveTask<C> {
    /// `IdleTask::start` 계열이 부르는 *crate-private* 조립 helper.
    pub(crate) fn from_parts(
        commands: mpsc::Sender<KernelCommand<C>>,
        cancel: CancellationToken,
        task_channels: Arc<TaskChannels<C>>,
        routing_task: Option<JoinHandle<()>>,
        extractor: Arc<dyn Extractor<C>>,
        primary_receiver: broadcast::Receiver<TaskEvent<C>>,
    ) -> Self {
        Self {
            commands,
            cancel,
            task_channels,
            routing_task,
            extractor,
            primary_receiver: StdMutex::new(Some(primary_receiver)),
        }
    }

    /// task broadcast 의 stream — `TaskEvent::AgentEnd` 도달 시 자연 종료.
    ///
    /// **첫 호출**: `IdleTask::start` 가 *commands.send 전에 subscribe* 한 *primary
    /// receiver* 를 take — *run 의 첫 이벤트부터 lossless* 수신 보장 (subscribe race
    /// 회피).
    ///
    /// **후속 호출**: fresh subscriber 발급 (호출 시점 position 부터). 다중 view
    /// 동시 구독 시나리오 지원. `&self` 라 lock 만 잠시 잡고 즉시 해제.
    ///
    /// broadcast lag 시 silent skip (θ-1 buffer 1024 라 정상 흐름 미발생).
    pub fn events(&self) -> impl Stream<Item = TaskEvent<C>> + Send + 'static {
        let mut rx = {
            // poisoned mutex 는 *발생 시* fallback subscribe 로 graceful degrade.
            let take_primary = self
                .primary_receiver
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            match take_primary {
                Some(receiver) => receiver,
                None => self.task_channels.events_tx.subscribe(),
            }
        };
        stream! {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let is_end = matches!(ev, TaskEvent::AgentEnd);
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

    /// abort 신호 — `CancellationToken::cancel()` 즉시 발동 (비차단).
    ///
    /// T-3 의 *주 표면* — task-loop 는 cancellation-first 정책이라 steer / follow_up
    /// 없이 abort + 새 run 패턴.
    pub fn abort(&self) {
        self.cancel.cancel();
    }

    /// 내부 `CancellationToken` 의 clone — *외부 task 에서 abort 발동 가능한* 통로.
    ///
    /// [`Self::abort`] 가 `&self` 라 [`Self::outcome`] 의 *self 소비* 이후에는
    /// 외부에서 abort 호출 불가능 (borrow + move 충돌). 본 method 는 outcome 진입
    /// *전에* token clone 을 반출 → 다른 tokio task 가 그 clone 으로 abort 발동
    /// 가능.
    ///
    /// # 사용 자리
    ///
    /// `ActiveTask::outcome().await` 진행 중 *외부 신호* (e.g., parent agent 의
    /// cancel 전파, 외부 timeout, supervisor 의 강제 종료) 로 abort 발동이 필요한
    /// 시나리오 — watcher tokio task 가 신호 대기 후 본 token clone 에 `.cancel()`
    /// 호출.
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
    /// let active = idle.start_with_text("compute X").await;
    /// let cancel_handle = active.cancel_handle();
    /// // cancel_handle 를 별 task 에 move — outcome 진행 중에도 abort 발동 가능.
    /// tokio::spawn(async move { cancel_handle.cancel(); });
    /// let (_outcome, _idle) = active.outcome().await;
    /// # }
    /// ```
    pub fn cancel_handle(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// `TaskOutcome<C>` 수령 + `IdleTask<C>` 복귀.
    ///
    /// `self` 소비 → 두 번째 호출 컴파일 차단. internal field (commands / cancel /
    /// task_channels / routing_task / extractor) 는 새 `IdleTask` 로 *재사용 이동*
    /// — actor / routing task 재spawn 안 함.
    ///
    /// `TaskOutcome` 은 routing task 가 *kernel `RunOutcome` 수신 시* `Extractor::
    /// extract` 적용하여 합성 — 본 메서드는 그 결과 채널에서 수령만.
    ///
    /// # Panics
    ///
    /// kernel actor 가 *outcome 발화 없이* 종료된 경우 panic — *I7 outcome
    /// invariant* (run 당 1 outcome) 위반. 정상 흐름 (kernel 의 Stop variant
    /// 어떤 것이든 outcome 발화) 에서는 발생하지 않음.
    pub async fn outcome(self) -> (TaskOutcome<C>, IdleTask<C>) {
        let outcome = {
            let mut rx = self.task_channels.outcomes_rx.lock().await;
            rx.recv()
                .await
                .expect("kernel emits 1 outcome per run — invariant")
        };
        let idle = IdleTask::from_parts(
            self.commands,
            self.cancel,
            self.task_channels,
            self.routing_task,
            self.extractor,
        );
        (outcome, idle)
    }
}
