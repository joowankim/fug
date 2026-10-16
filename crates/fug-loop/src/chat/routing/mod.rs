//! Internal routing dispatch task — kernel channels → chat channels.
//!
//! 기획 § 핵심 시그니처 *Routing dispatch task* 구현.
//!
//! 3 kernel 채널 처리:
//! - `events` (broadcast `AgentEvent<C>`) → `translate_event` 로 `ChatEvent<C>` 1:1
//!   미러 변환 후 chat broadcast 재발행.
//! - `commits` (mpsc `Committed<AgentMessage<C>>`) → η-2c persistence wiring 진입.
//!   `Option<CommitSaver<C>>` Some 일 때 *inline `save(...)` + 실패 시
//!   `PersistErrorHandler::handle`*. None 이면 *드레인만* (η-1 동작 보존).
//!   *boundary task 미적용* — `docs/history/eta-2c-resume.md § 제약 조건 §
//!   성능` 의 *의식 trade-off* 단락 참조.
//! - `outcomes` (mpsc `RunOutcome<C>`) → chat outcomes mpsc 로 forward — `ActiveChat::
//!   outcome` 의 await 가 수령.
//!
//! 모든 kernel 채널이 close → `tokio::select!` 의 `else` 분기 → task 자연 종료
//! (명시 cancel 불필요).

use std::sync::Arc;

use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinHandle;

use fug_kernel::{CommitSaver, PersistErrorHandler, RunOutcome};
use fug_types::{AgentEvent, AgentMessage, Committed, CustomMsg, MessageRef};

use crate::chat::event::ChatEvent;

/// chat 측 channel bundle — `Arc<ChatChannels<C>>` 로 `IdleChat` / `ActiveChat`
/// 둘 다 공유 보유.
///
/// `outcomes_rx` 가 `Mutex` 로 감싸진 이유: `Arc<Self>` 공유 보유 → `&mut Receiver`
/// 불가 → `Mutex::lock().await` 로 *공유 mutable 접근* 제공. lock contention 은
/// `ActiveChat::outcome` 호출 시점만 — *concurrent recv 시도가 의미상 1 회* 라
/// 실 contention 0.
pub(crate) struct ChatChannels<C: CustomMsg> {
    pub events_tx: broadcast::Sender<ChatEvent<C>>,
    pub outcomes_rx: Mutex<mpsc::Receiver<RunOutcome<C>>>,
}

/// chat broadcast capacity — 정상 흐름 lag 미발생 보장 (η-1 시점 subscriber ≤ 3).
pub(crate) const DEFAULT_CHAT_EVENT_BUFFER: usize = 1024;

/// chat outcomes mpsc capacity — run 당 1 outcome 이므로 1 충분.
pub(crate) const DEFAULT_CHAT_OUTCOME_BUFFER: usize = 1;

/// persistence wiring 묶음 — `(saver, error_handler)` 가 *함께 owned by routing task*.
/// task-loop 의 `PersistenceHandlers` 와 정합. `saver` 가 `Some` 이면 commits arm +
/// drain 자리 *inline save*, `None` 이면 *드레인만* (η-1 동작 보존). save 실패 시
/// `error_handler.handle` 위임 — § 6 errors-as-data 정합.
///
/// size-limits 정합 — 본 bundle 없이 두면 routing 내부 함수가 6+ params 진입.
pub(crate) struct PersistenceHandlers<C: CustomMsg> {
    pub saver: Option<Arc<dyn CommitSaver<C>>>,
    pub error_handler: Arc<dyn PersistErrorHandler>,
}

/// chat 측 sender 묶음 — `(events_tx, outcomes_tx)` 가 *함께 owned by routing task*.
/// `spawn_routing_task` / `routing_loop` / `drain_on_events_closed` 가 양쪽 모두
/// 보유 → 묶어 5-param 한도 정합.
pub(crate) struct ChatRoutingOutputs<C: CustomMsg> {
    pub events_tx: broadcast::Sender<ChatEvent<C>>,
    pub outcomes_tx: mpsc::Sender<RunOutcome<C>>,
}

// θ-2a (FUG-34): CommitSaver / PersisterCommitSaver / PersistErrorHandler 의
// source of truth 가 fug-kernel 으로 흡수 — task-loop 가 *두 번째 호출자* 등장
// 후 sync footgun 회피. chat-loop 의 routing 동작 + 시그니처 *불변* — import
// 경로만 `crate::chat::persist_error::...` / `super::PersisterCommitSaver` 에서
// `fug_kernel::...` 으로 교체.

/// kernel 채널들을 chat 채널들로 routing 하는 task 를 `tokio::spawn`.
///
/// returned `JoinHandle` 은 `IdleChat::shutdown` 에서 `await` 으로 *비정상 종료
/// surface* (정상 흐름은 kernel 채널 close 로 자연 종료).
///
/// `persistence.saver` 가 `Some` 이면 commits arm 안 *inline save*, `None` 이면
/// *드레인만* (η-1 동작 보존).
pub(crate) fn spawn_routing_task<C: CustomMsg>(
    kernel_events: broadcast::Receiver<AgentEvent<C>>,
    kernel_commits: mpsc::Receiver<Committed<AgentMessage<C>>>,
    kernel_outcomes: mpsc::Receiver<RunOutcome<C>>,
    outputs: ChatRoutingOutputs<C>,
    persistence: PersistenceHandlers<C>,
) -> JoinHandle<()> {
    tokio::spawn(routing_loop(
        kernel_events,
        kernel_commits,
        kernel_outcomes,
        outputs,
        persistence,
    ))
}

/// 한 commit 의 save 처리 — `persistence.saver` `Some` 일 때만 호출, 실패 시
/// `persistence.error_handler` 위임. 정상 commits arm + events.Closed drain 분기 +
/// AgentEnd 직전 drain 3 자리의 공통 본체.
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

/// 3 kernel 채널을 1 chat broadcast + 1 chat outcomes 로 routing 하는 본체.
///
/// commits / outcomes 의 None arm 처리 없음 — kernel events Closed 분기에서 통합
/// break + drain. 그 외 sender drop 단독은 *events 측 break 대기* (kernel actor 의
/// commands close → events/commits/outcomes 의 동기 close 가정).
///
/// FUG-80 — `biased;` 로 events arm 우선. 본 정책 + *AgentEnd 직전 commits drain*
/// 의 결합이 *순서 invariant 2 가지* 보장:
/// (1) AgentStart 가 broadcast 첫 이벤트 (unbiased 자리의 race 차단).
/// (2) MessageEnd 가 AgentEnd 앞 (subscriber 의 AgentEnd-break 뒤로 안 밀림).
/// commits arm 도 *events 비는 자리* 자연 진입 — 정상 streaming 중 commits 가
/// *길게 buffered* 되는 race 부재. starvation 부재.
async fn routing_loop<C: CustomMsg>(
    mut kernel_events: broadcast::Receiver<AgentEvent<C>>,
    mut kernel_commits: mpsc::Receiver<Committed<AgentMessage<C>>>,
    mut kernel_outcomes: mpsc::Receiver<RunOutcome<C>>,
    outputs: ChatRoutingOutputs<C>,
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
                        &mut kernel_commits,
                        &mut kernel_outcomes,
                        &outputs,
                        &persistence,
                    )
                    .await;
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
                    broadcast_run_ended(&run_outcome.stop_reason, &outputs.events_tx);
                    let _ = outputs.outcomes_tx.send(run_outcome).await;
                }
            },
            else => break,
        }
    }
}

/// events arm 의 *한 kernel event 처리* 합성. AgentEnd 자리에는 *pending commits
/// 먼저 drain* 후 forward — `routing_loop` 의 select! arm 본체를 size-limits
/// (함수 최대 50줄) 정합 자리로 분리.
///
/// AgentEnd 직전 drain 의 이유: commits arm 이 *AgentEnd 후로 밀려* derive 한
/// MessageEnd 가 subscriber 의 AgentEnd-break 뒤로 빠지는 race 차단. kernel
/// actor 가 events.AgentEnd 보다 *먼저* 모든 commits 를 send → drain 자리에
/// 누락 0.
async fn handle_kernel_event<C: CustomMsg>(
    agent_ev: AgentEvent<C>,
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    chat_events_tx: &broadcast::Sender<ChatEvent<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    if matches!(agent_ev, AgentEvent::AgentEnd) {
        drain_pending_commits(kernel_commits, chat_events_tx, persistence).await;
    }
    forward_translated_event(agent_ev, chat_events_tx);
}

/// translate + chat broadcast 재발행. subscriber 부재 시 send Err — broadcast
/// 의 정상 동작 (no-recv 무시).
fn forward_translated_event<C: CustomMsg>(
    agent_ev: AgentEvent<C>,
    chat_events_tx: &broadcast::Sender<ChatEvent<C>>,
) {
    if let Some(chat_ev) = translate_event(agent_ev) {
        let _ = chat_events_tx.send(chat_ev);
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
    outputs: &ChatRoutingOutputs<C>,
    persistence: &PersistenceHandlers<C>,
) {
    while let Some(committed) = kernel_commits.recv().await {
        save_commit(&committed, persistence).await;
        derive_message_end(&committed, &outputs.events_tx);
    }
    while let Some(run_outcome) = kernel_outcomes.recv().await {
        broadcast_run_ended(&run_outcome.stop_reason, &outputs.events_tx);
        let _ = outputs.outcomes_tx.send(run_outcome).await;
    }
}

/// `RunOutcome.stop_reason` 자리 그대로 `ChatEvent::RunEnded { stop }` broadcast
/// 발화 (FUG-86). 정상 outcomes arm + events.Closed drain 두 자리에서 호출 —
/// kernel 의 모든 `Stop` 결정이 chat broadcast 자리 도달 보장. 시각화 layer
/// (chat-cli TUI) 가 `Stop` variant 자리 분류 결정 (e.g. `StreamError` →
/// 빨강 알림, `NoToolCalls` → 부재).
///
/// `let _ =` — subscriber 부재 자리 send Err *silent skip*. lossy broadcast
/// 표준 패턴 (`derive_message_end` 정합).
fn broadcast_run_ended<C: CustomMsg>(
    stop: &fug_types::Stop,
    chat_events_tx: &broadcast::Sender<ChatEvent<C>>,
) {
    let _ = chat_events_tx.send(ChatEvent::RunEnded { stop: stop.clone() });
}

/// `docs/concept/03-channels.md:76` 의 *MessageEnd 이벤트 유래* 그대로 — commits
/// 자리 도착한 `Committed` 로 `ChatEvent::MessageEnd { Committed }` broadcast.
///
/// commits arm 정상 분기 + events.Closed drain 분기 + AgentEnd 직전 drain — 3 자리
/// 모두 동일 호출. chat-cli 의 *prefill_history* (resume 자리) 와 *live flow* 의 표시
/// 경로 정합. UI 측이 항상 MessageEnd 도착 자리 *한 번* 메시지를 history 에 진입.
///
/// `let _ =` — subscriber 부재 자리 send Err *silent skip*. lossy broadcast 표준
/// 패턴.
fn derive_message_end<C: CustomMsg>(
    committed: &Committed<AgentMessage<C>>,
    chat_events_tx: &broadcast::Sender<ChatEvent<C>>,
) {
    let message = MessageRef::Committed(Arc::new(committed.clone()));
    let _ = chat_events_tx.send(ChatEvent::MessageEnd { message });
}

/// AgentEnd forward *직전* 진입 — commits buffer 의 *남은* commit 모두 save +
/// derive MessageEnd. `try_recv` 비차단 — buffer 만 비우고 즉시 반환.
///
/// kernel actor 의 emit 순서 invariant: *모든 stage commits → emit_turn_end →
/// finalize.AgentEnd*. 즉 events 의 AgentEnd 도착 시점에 commits 측 sender 가 *모든
/// commit 을 이미 보냈음* 보장 → try_recv 가 정확히 *해당 run 의 남은 commits* 잡음.
async fn drain_pending_commits<C: CustomMsg>(
    kernel_commits: &mut mpsc::Receiver<Committed<AgentMessage<C>>>,
    chat_events_tx: &broadcast::Sender<ChatEvent<C>>,
    persistence: &PersistenceHandlers<C>,
) {
    while let Ok(committed) = kernel_commits.try_recv() {
        save_commit(&committed, persistence).await;
        derive_message_end(&committed, chat_events_tx);
    }
}

/// kernel `AgentEvent` → chat `ChatEvent` 1:1 미러 변환.
///
/// η-1 시점은 *passthrough + 이름 정합* 만. AgentEvent 가 `#[non_exhaustive]`
/// 라 본 match 는 *exhaustive 불가* — 알려진 10 variant 명시 + `_ => None` 으로
/// future variant *silent skip*. η-app 진입 시 새 kernel variant 가 추가되면
/// 본 match 에 case 추가 + ChatEvent 비파괴 variant 도입.
fn translate_event<C: CustomMsg>(ev: AgentEvent<C>) -> Option<ChatEvent<C>> {
    match ev {
        AgentEvent::AgentStart => Some(ChatEvent::AgentStart),
        AgentEvent::TurnStart { turn_idx } => Some(ChatEvent::TurnStart { turn_idx }),
        AgentEvent::MessageStart { message } => Some(ChatEvent::MessageStart { message }),
        AgentEvent::AssistantUpdate { message } => Some(ChatEvent::AssistantUpdate { message }),
        AgentEvent::MessageEnd { message } => Some(ChatEvent::MessageEnd { message }),
        AgentEvent::ToolStart {
            call_id,
            name,
            arguments,
        } => Some(ChatEvent::ToolStart {
            call_id,
            name,
            arguments,
        }),
        AgentEvent::ToolUpdate { call_id } => Some(ChatEvent::ToolUpdate { call_id }),
        AgentEvent::ToolEnd { call_id, outcome } => {
            Some(ChatEvent::ToolEnd { call_id, outcome })
        }
        AgentEvent::TurnEnd { turn_idx } => Some(ChatEvent::TurnEnd { turn_idx }),
        AgentEvent::AgentEnd => Some(ChatEvent::AgentEnd),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
