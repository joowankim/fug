//! Internal routing dispatch task — kernel channels → task channels.
//!
//! 기획 § 핵심 시그니처 *Routing dispatch task* 구현. chat-loop (η-1) 의 routing
//! 패턴 *재사용* + task 의 *outcome 후처리* (Extractor 적용) 추가.
//!
//! 3 kernel 채널 처리:
//! - `events` (broadcast `AgentEvent<C>`) → `translate_event` 로 `TaskEvent<C>` 1:1
//!   미러 변환 후 task broadcast 재발행.
//! - `commits` (mpsc `Committed<AgentMessage<C>>`) → **drain only** (θ-1). θ-2a
//!   진입 시 persistence backend 콜백 자리 — *Application 책임* (T-13) 이라
//!   task-loop 내 진입 안 함, application 측이 직접 kernel commits 구독 검토.
//! - `outcomes` (mpsc `RunOutcome<C>`) → **Extractor 적용 후 `TaskOutcome` 합성**
//!   → task outcomes mpsc 로 forward. `ActiveTask::outcome` 의 await 가 수령.
//!
//! 모든 kernel 채널이 close → `tokio::select!` 의 `else` 분기 → task 자연 종료.

use std::sync::Arc;

use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinHandle;

use fug_kernel::{CommitSaver, PersistErrorHandler, RunOutcome};
use fug_types::{AgentEvent, AgentMessage, Committed, CustomMsg, MessageRef};

use crate::task::event::TaskEvent;
use crate::task::extractor::Extractor;
use crate::task::outcome::TaskOutcome;

/// task 측 channel bundle — `Arc<TaskChannels<C>>` 로 `IdleTask` / `ActiveTask`
/// 둘 다 공유 보유.
///
/// `outcomes_rx` 가 `Mutex` 로 감싸진 이유: `Arc<Self>` 공유 보유 → `&mut Receiver`
/// 불가 → `Mutex::lock().await` 로 *공유 mutable 접근* 제공. lock contention 은
/// `ActiveTask::outcome` 호출 시점만 — *concurrent recv 시도가 의미상 1 회*.
pub(crate) struct TaskChannels<C: CustomMsg> {
    pub events_tx: broadcast::Sender<TaskEvent<C>>,
    pub outcomes_rx: Mutex<mpsc::Receiver<TaskOutcome<C>>>,
}

/// task broadcast capacity — 정상 흐름 lag 미발생 보장 (θ-1 시점 subscriber ≤ 3).
pub(crate) const DEFAULT_TASK_EVENT_BUFFER: usize = 1024;

/// task outcomes mpsc capacity — run 당 1 outcome 이므로 1 충분.
pub(crate) const DEFAULT_TASK_OUTCOME_BUFFER: usize = 1;

/// kernel actor 의 3 출력 채널을 routing task 로 *함께* 전달하는 묶음.
///
/// 셋은 *항상 같이 owned by routing task* (분리 소유 시나리오 없음) — 파라미터
/// 묶음으로 size-limits 의 5-param 한도 정합.
pub(crate) struct KernelRoutingInputs<C: CustomMsg> {
    pub events: broadcast::Receiver<AgentEvent<C>>,
    pub commits: mpsc::Receiver<Committed<AgentMessage<C>>>,
    pub outcomes: mpsc::Receiver<RunOutcome<C>>,
}

/// persistence wiring 묶음 — `(saver, error_handler)` 가 *함께 owned by routing
/// task*. `saver` 가 `Some` 이면 commits arm + events Closed 분기 drain +
/// drain-before-outcome 에서 *inline save*, `None` 이면 *드레인만*. save 실패 시
/// `error_handler.handle` 위임 — § 6 errors-as-data 정합 (루프 진행 차단 0).
///
/// `NoPersister` 분기에서도 *error_handler 는 항상 유효* — saver=None 이라 호출
/// 자체 없으나 size-limits 의 단일 묶음 정합 + 향후 *NoPersister + 자체 logger*
/// 패턴 진입 시 비파괴 활용.
pub(crate) struct PersistenceHandlers<C: CustomMsg> {
    pub saver: Option<Arc<dyn CommitSaver<C>>>,
    pub error_handler: Arc<dyn PersistErrorHandler>,
}

/// task 측 sender 묶음 — `(events_tx, outcomes_tx)` 가 *함께 owned by routing task*.
/// `spawn_routing_task` / `routing_loop` / `drain_on_events_closed` /
/// `drain_pending_commits_then_forward` 가 양쪽 모두 보유 → 묶어 5-param 한도 정합.
pub(crate) struct TaskRoutingOutputs<C: CustomMsg> {
    pub events_tx: broadcast::Sender<TaskEvent<C>>,
    pub outcomes_tx: mpsc::Sender<TaskOutcome<C>>,
}

/// kernel 채널들을 task 채널들로 routing 하는 task 를 `tokio::spawn`.
///
/// `extractor` 는 `outcomes` 분기에서 final transcript 에 적용되어 `TaskOutcome`
/// 의 `extracted` 필드 생성.
///
/// `persistence` 가 *saver + error_handler* 묶음 — 자세히는 `PersistenceHandlers`
/// 참조.
///
/// **heavy cleanup on outcomes** — outcomes arm 의 forward 전에 buffered commits
/// 를 drain + save. kernel actor 가 *single-actor FIFO* 라 outcome 시점에 이 run
/// 의 모든 commit 이 이미 send 완료 → buffer 만 비우면 충분. `ActiveTask::outcome()
/// .await` 반환 = persister.save 완료 보장.
///
/// returned `JoinHandle` 은 `IdleTask::shutdown` 에서 `await` 으로 *비정상 종료
/// surface* (정상 흐름은 kernel 채널 close 로 자연 종료).
pub(crate) fn spawn_routing_task<C: CustomMsg>(
    kernel: KernelRoutingInputs<C>,
    outputs: TaskRoutingOutputs<C>,
    extractor: Arc<dyn Extractor<C>>,
    persistence: PersistenceHandlers<C>,
) -> JoinHandle<()> {
    tokio::spawn(routing_loop(kernel, outputs, extractor, persistence))
}

/// 한 commit 의 save 처리 — `persistence.saver` `Some` 일 때만 호출, 실패 시
/// `persistence.error_handler` 위임. commits arm 정상 분기 + drain 자리의 공통 본체.
async fn save_commit<C: CustomMsg>(
    committed: &Committed<AgentMessage<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    let Some(saver) = persistence.saver.as_ref() else {
        return;
    };
    if let Err(err) = saver.save(committed).await {
        persistence.error_handler.handle(&*err);
    }
}

/// 3 kernel 채널을 task broadcast + outcomes 로 routing — chat-loop 의 `routing_loop`
/// 정합 + outcome 합성 (extractor 적용) 추가.
///
/// commits / outcomes None arm 처리 없음 — kernel events Closed 분기에서 통합
/// break + drain. broadcast Lagged 는 silent skip (buffer 1024 라 정상 흐름 미발생).
///
/// FUG-80 — `biased;` events 우선 + AgentEnd 직전 drain (chat-loop 정합). 순서
/// invariant 2 가지 보장: AgentStart 가 첫 이벤트, MessageEnd 가 AgentEnd 앞.
async fn routing_loop<C: CustomMsg>(
    KernelRoutingInputs {
        events: mut kernel_events,
        commits: mut kernel_commits,
        outcomes: mut kernel_outcomes,
    }: KernelRoutingInputs<C>,
    outputs: TaskRoutingOutputs<C>,
    extractor: Arc<dyn Extractor<C>>,
    persistence: PersistenceHandlers<C>,
) {
    loop {
        tokio::select! {
            biased;
            ev = kernel_events.recv() => match ev {
                Ok(agent_ev) => handle_kernel_event(
                    agent_ev,
                    &mut kernel_commits,
                    &outputs.events_tx,
                    &persistence,
                ).await,
                Err(broadcast::error::RecvError::Lagged(_n)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    drain_on_events_closed(
                        &mut kernel_commits, &mut kernel_outcomes,
                        &outputs, &extractor, &persistence,
                    ).await;
                    break;
                }
            },
            commit = kernel_commits.recv() => {
                if let Some(committed) = commit {
                    save_commit(&committed, &persistence).await;
                    derive_message_end(&committed, &outputs.events_tx);
                }
            },
            outcome = kernel_outcomes.recv() => {
                if let Some(run_outcome) = outcome {
                    drain_pending_commits_then_forward(
                        run_outcome, &mut kernel_commits,
                        &outputs, &extractor, &persistence,
                    ).await;
                }
            },
            else => break,
        }
    }
}

/// events arm 의 *한 kernel event 처리* 합성 — chat-loop 의 `handle_kernel_event`
/// 정합. AgentEnd 직전 *pending commits drain* 으로 MessageEnd 가 AgentEnd 뒤로
/// 밀리는 race 차단.
async fn handle_kernel_event<C: CustomMsg>(
    agent_ev: AgentEvent<C>,
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    task_events_tx: &broadcast::Sender<TaskEvent<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    if matches!(agent_ev, AgentEvent::AgentEnd) {
        drain_pending_commits(kernel_commits, task_events_tx, persistence).await;
    }
    forward_translated_event(agent_ev, task_events_tx);
}

/// translate + task broadcast 재발행. subscriber 부재 시 send Err — broadcast
/// 정상 동작 (no-recv 무시).
fn forward_translated_event<C: CustomMsg>(
    agent_ev: AgentEvent<C>,
    task_events_tx: &broadcast::Sender<TaskEvent<C>>,
) {
    if let Some(task_ev) = translate_event(agent_ev) {
        let _ = task_events_tx.send(task_ev);
    }
}

/// kernel events sender drop 시 남은 commits + outcomes 드레인.
///
/// events 분기를 다시 polling 하면 즉시 Closed → 무한 spin loop — 본 helper
/// 호출 후 routing_loop 가 *반드시* break.
///
/// commits 드레인 시점에도 save 호출 — kernel actor shutdown 직전 commit 한
/// 메시지가 *영속화 race* 차단 (commits sender drop 후 buffer 잔존 메시지 처리).
async fn drain_on_events_closed<C: CustomMsg>(
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    kernel_outcomes: &mut mpsc::Receiver<RunOutcome<C>>,
    outputs: &TaskRoutingOutputs<C>,
    extractor: &Arc<dyn Extractor<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    while let Some(committed) = kernel_commits.recv().await {
        save_commit(&committed, persistence).await;
        derive_message_end(&committed, &outputs.events_tx);
    }
    while let Some(run_outcome) = kernel_outcomes.recv().await {
        forward_outcome(run_outcome, extractor, &outputs.outcomes_tx).await;
    }
}

/// *heavy cleanup* — outcome forward 전에 buffered commits 모두 drain + save.
/// kernel 이 single-actor FIFO 라 outcome 시점에 *이 run 의 모든 commit 이 이미
/// send 완료* — `try_recv` 가 buffer 만 비우면 충분 (channel poll 자체는 비차단).
/// 결과: `ActiveTask::outcome().await` 반환 = *이 run 의 모든 committed 메시지
/// persister.save 완료* 보장.
///
/// **지연 비용**: drain 안 `save_commit().await` 는 *각각 I/O 차단* (예: jsonl
/// fsync). N commits × fsync latency 만큼 outcome 도달 시점에 누적 — *정확성
/// (완전 영속화 강제) vs 지연 (outcome 도달 시 I/O 대기) trade-off* 의 정확성 측
/// 선택. LLM round-trip 대비 일반 사용 (N ≤ 5, fsync ms 단위) 시 무시 가능.
/// 미세 latency 민감 시 *batch-flush persister adapter* 자리 (별 task).
///
/// **순차 save** (parallel 아님): jsonl 의 append-only 단일 writer assumption +
/// commit 순서 = save 순서 invariant 보존. 다른 adapter (분산 log 등) 가 parallel
/// 안전하면 그 adapter 측 내부 batching.
///
/// chat-loop 와 차이 — chat 은 shutdown 시점에만 drain (optional), task 는
/// outcome 시점에 drain (강제). 통합 테스트가 회귀 가드.
async fn drain_pending_commits_then_forward<C: CustomMsg>(
    run_outcome: RunOutcome<C>,
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    outputs: &TaskRoutingOutputs<C>,
    extractor: &Arc<dyn Extractor<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    while let Ok(committed) = kernel_commits.try_recv() {
        save_commit(&committed, persistence).await;
        derive_message_end(&committed, &outputs.events_tx);
    }
    forward_outcome(run_outcome, extractor, &outputs.outcomes_tx).await;
}

/// `docs/concept/03-channels.md:76` 의 *MessageEnd 이벤트 유래* 그대로 — commits
/// 자리 도착한 `Committed` 로 `TaskEvent::MessageEnd { Committed }` broadcast.
///
/// 4 호출 자리 (commits arm 정상 분기 + AgentEnd 직전 drain + events.Closed drain
/// 분기 + outcome 전 drain-before-outcome) 모두 동일. headless task application
/// 자리도 *event 구독자 (예: progress log)* 가 commit 시점 자연 인지 진입.
///
/// `let _ =` — subscriber 부재 자리 send Err *silent skip*. lossy broadcast 표준
/// 패턴.
fn derive_message_end<C: CustomMsg>(
    committed: &Committed<AgentMessage<C>>,
    task_events_tx: &broadcast::Sender<TaskEvent<C>>,
) {
    let message = MessageRef::Committed(Arc::new(committed.clone()));
    let _ = task_events_tx.send(TaskEvent::MessageEnd { message });
}

/// AgentEnd forward 직전 commits buffer drain — `try_recv` 비차단. chat-loop 의
/// `drain_pending_commits` 와 동일 의도 — MessageEnd 가 AgentEnd 후로 밀려 stream
/// subscriber 가 놓치는 race 차단.
async fn drain_pending_commits<C: CustomMsg>(
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    task_events_tx: &broadcast::Sender<TaskEvent<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    while let Ok(committed) = kernel_commits.try_recv() {
        save_commit(&committed, persistence).await;
        derive_message_end(&committed, task_events_tx);
    }
}

/// kernel `RunOutcome` 에 extractor 적용 → `TaskOutcome` 합성하여 task outcomes
/// mpsc 로 forward. *outcome 합성의 단일 규칙* — closed-drain 과 정상 recv 분기에서
/// 둘 다 호출.
async fn forward_outcome<C: CustomMsg>(
    run_outcome: RunOutcome<C>,
    extractor: &Arc<dyn Extractor<C>>,
    task_outcomes_tx: &mpsc::Sender<TaskOutcome<C>>,
) {
    let extracted = extractor.extract(&run_outcome.final_messages);
    let task_outcome = TaskOutcome::new(run_outcome, extracted);
    let _ = task_outcomes_tx.send(task_outcome).await;
}

/// kernel `AgentEvent` → task `TaskEvent` 1:1 미러 변환.
///
/// θ-1 시점은 *passthrough + 이름 정합* 만. AgentEvent 가 `#[non_exhaustive]`
/// 라 본 match 는 *exhaustive 불가* — 알려진 10 variant 명시 + `_ => None` 으로
/// future variant *silent skip*.
fn translate_event<C: CustomMsg>(ev: AgentEvent<C>) -> Option<TaskEvent<C>> {
    match ev {
        AgentEvent::AgentStart => Some(TaskEvent::AgentStart),
        AgentEvent::TurnStart { turn_idx } => Some(TaskEvent::TurnStart { turn_idx }),
        AgentEvent::MessageStart { message } => Some(TaskEvent::MessageStart { message }),
        AgentEvent::AssistantUpdate { message } => Some(TaskEvent::AssistantUpdate { message }),
        AgentEvent::MessageEnd { message } => Some(TaskEvent::MessageEnd { message }),
        AgentEvent::ToolStart {
            call_id,
            name,
            arguments,
        } => Some(TaskEvent::ToolStart {
            call_id,
            name,
            arguments,
        }),
        AgentEvent::ToolUpdate { call_id } => Some(TaskEvent::ToolUpdate { call_id }),
        AgentEvent::ToolEnd { call_id, outcome } => {
            Some(TaskEvent::ToolEnd { call_id, outcome })
        }
        AgentEvent::TurnEnd { turn_idx } => Some(TaskEvent::TurnEnd { turn_idx }),
        AgentEvent::AgentEnd => Some(TaskEvent::AgentEnd),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
