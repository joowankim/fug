//! `routing` 모듈의 단위 테스트 — `translate_event` 1:1 매핑 + routing task
//! end-to-end (real channels) 시나리오.

use std::sync::Arc;
use std::time::Duration;

use rstest::{fixture, rstest};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use fug_kernel::RunOutcome;
use fug_types::{
    AgentEvent, AgentMessage, AssistantMessage, Committed, ContentBlock, MessageId, MessageRef,
    NoCustom, Partial, TextBlock, ToolCallId, ToolOutcome,
};

use super::{
    KernelRoutingInputs, PersistenceHandlers, TaskRoutingOutputs, spawn_routing_task,
    translate_event,
};
use crate::task::event::TaskEvent;
use crate::task::extractor::LastAssistantTextExtractor;
use crate::task::outcome::TaskOutcome;

const RECV_TIMEOUT: Duration = Duration::from_millis(200);

#[fixture]
fn sample_partial_ref() -> MessageRef<NoCustom> {
    let am = AssistantMessage {
        id: MessageId("m_1".into()),
        content: vec![ContentBlock::Text(TextBlock { text: "hi".into() })],
        stop_reason: None,
        usage: None,
    };
    MessageRef::Partial(Arc::new(Partial(am)))
}

// ---------- translate_event 1:1 매핑 ----------

#[rstest]
fn translate_agent_start_maps_to_task_agent_start() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::AgentStart;

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(Some(TaskEvent::AgentStart), task_ev);
}

#[rstest]
fn translate_turn_start_preserves_idx() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::TurnStart { turn_idx: 3 };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(Some(TaskEvent::TurnStart { turn_idx: 3 }), task_ev);
}

#[rstest]
fn translate_message_start_passes_message_ref(sample_partial_ref: MessageRef<NoCustom>) {
    // arrange
    let ev = AgentEvent::MessageStart {
        message: sample_partial_ref.clone(),
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(TaskEvent::MessageStart {
            message: sample_partial_ref
        }),
        task_ev,
    );
}

#[rstest]
fn translate_assistant_update_passes_message_ref(sample_partial_ref: MessageRef<NoCustom>) {
    // arrange
    let ev = AgentEvent::AssistantUpdate {
        message: sample_partial_ref.clone(),
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(TaskEvent::AssistantUpdate {
            message: sample_partial_ref
        }),
        task_ev,
    );
}

#[rstest]
fn translate_message_end_passes_message_ref() {
    // arrange — Committed 변종 (User 메시지) 으로 검증.
    let committed = Arc::new(Partial(AgentMessage::<NoCustom>::User("done".into())).commit());
    let msg_ref = MessageRef::Committed(committed);
    let ev = AgentEvent::MessageEnd {
        message: msg_ref.clone(),
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(Some(TaskEvent::MessageEnd { message: msg_ref }), task_ev);
}

#[rstest]
fn translate_tool_start_preserves_all_fields() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::ToolStart {
        call_id: ToolCallId("c_1".into()),
        name: "search".into(),
        arguments: r#"{"q":"rust"}"#.into(),
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(TaskEvent::ToolStart {
            call_id: ToolCallId("c_1".into()),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }),
        task_ev,
    );
}

#[rstest]
fn translate_tool_update_passes_call_id() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::ToolUpdate {
        call_id: ToolCallId("c_1".into()),
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(TaskEvent::ToolUpdate {
            call_id: ToolCallId("c_1".into())
        }),
        task_ev,
    );
}

#[rstest]
fn translate_tool_end_passes_call_id_and_outcome() {
    // FUG-91 Q7 — task routing 의 AgentEvent::ToolEnd { outcome: Err { summary } }
    // 자리 TaskEvent::ToolEnd { outcome: Err { summary } } 통과. summary 자리
    // raw payload 보존 — task-cli 자리 user-facing 매핑은 별 task 후속.
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::ToolEnd {
        call_id: ToolCallId("c_1".into()),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"execution","msg":"boom"}"#.into(),
        },
    };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(TaskEvent::ToolEnd {
            call_id: ToolCallId("c_1".into()),
            outcome: ToolOutcome::Err {
                summary: r#"{"error":"execution","msg":"boom"}"#.into(),
            },
        }),
        task_ev,
    );
}

#[rstest]
fn translate_turn_end_preserves_idx() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::TurnEnd { turn_idx: 5 };

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(Some(TaskEvent::TurnEnd { turn_idx: 5 }), task_ev);
}

#[rstest]
fn translate_agent_end_maps_to_task_agent_end() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::AgentEnd;

    // act
    let task_ev = translate_event(ev);

    // assert
    assert_eq!(Some(TaskEvent::AgentEnd), task_ev);
}

// ---------- routing_task end-to-end (real channels) ----------

/// Helper — 4 kernel + 2 task channel 페어 생성 + routing task spawn (default extractor).
#[allow(clippy::type_complexity)]
fn setup_routing() -> (
    broadcast::Sender<AgentEvent<NoCustom>>,
    mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    mpsc::Sender<RunOutcome<NoCustom>>,
    broadcast::Receiver<TaskEvent<NoCustom>>,
    mpsc::Receiver<TaskOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (tev_tx, tev_rx) = broadcast::channel(32);
    let (tout_tx, tout_rx) = mpsc::channel(32);
    let extractor = Arc::new(LastAssistantTextExtractor);
    let handle = spawn_routing_task::<NoCustom>(
        KernelRoutingInputs {
            events: kev_rx,
            commits: kcm_rx,
            outcomes: kout_rx,
        },
        TaskRoutingOutputs {
            events_tx: tev_tx,
            outcomes_tx: tout_tx,
        },
        extractor,
        // NoPersister 분기 회귀 — saver=None + default error_handler.
        PersistenceHandlers {
            saver: None,
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, tev_rx, tout_rx, handle)
}

#[tokio::test]
async fn routing_task_forwards_kernel_event_to_task_broadcast() {
    // arrange
    let (kev_tx, _kcm_tx, _kout_tx, mut tev_rx, _tout_rx, _handle) = setup_routing();

    // act — kernel events 측에 발화.
    kev_tx
        .send(AgentEvent::TurnStart { turn_idx: 1 })
        .expect("subscriber present");
    let received = timeout(RECV_TIMEOUT, tev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("task broadcast forwards event");

    // assert
    assert_eq!(TaskEvent::TurnStart { turn_idx: 1 }, received);
}

#[tokio::test]
async fn routing_task_commits_arm_derives_message_end_task_event() {
    // FUG-80: docs/concept/03-channels.md:76 의 *MessageEnd 이벤트 유래* 그대로 —
    // commits arm 진입 자리 TaskEvent::MessageEnd { Committed } 가 task broadcast 로
    // 1회 발화. chat / task routing 모두 같은 책임 — 본 회귀가 task 측 보호.

    // arrange
    let (_kev_tx, kcm_tx, _kout_tx, mut tev_rx, _tout_rx, _handle) = setup_routing();

    // act — commits 발화.
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed.clone()).await.expect("commits open");

    // assert — TaskEvent::MessageEnd { Committed } 가 broadcast 로 발화.
    let received = timeout(RECV_TIMEOUT, tev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("task broadcast forwards MessageEnd");
    match received {
        TaskEvent::MessageEnd {
            message: MessageRef::Committed(arc),
        } => match arc.get() {
            AgentMessage::User(text) => assert_eq!("hi", text),
            other => panic!("expected User in Committed, got {other:?}"),
        },
        other => panic!("expected TaskEvent::MessageEnd Committed, got {other:?}"),
    }
}

// routing_task_forwards_kernel_outcome_with_extracted —
// `RunOutcome` 가 `#[non_exhaustive]` + 외부 생성자 없음 → 단위 테스트에서
// *RunOutcome 생성 불가*. commit 7 의 통합 테스트 (`tests/happy_path.rs`) 가
// kernel actor 자연 발화 경유로 검증.

#[tokio::test]
async fn routing_task_exits_when_all_kernel_senders_dropped() {
    // arrange
    let (kev_tx, kcm_tx, kout_tx, _tev_rx, _tout_rx, handle) = setup_routing();

    // act — 모든 kernel sender drop → routing task 자연 종료.
    drop(kev_tx);
    drop(kcm_tx);
    drop(kout_tx);

    // assert — JoinHandle 가 곧 완료.
    let join_result = timeout(RECV_TIMEOUT, handle).await;
    assert!(
        join_result.is_ok(),
        "routing task must exit within timeout after all senders drop",
    );
    assert!(
        join_result.unwrap().is_ok(),
        "routing task must exit cleanly (no panic)",
    );
}

// ─── θ-2a (FUG-34) routing task with saver ────────────────────────────

use std::sync::Mutex as StdMutex;

use async_trait::async_trait;

use fug_kernel::{CommitSaver, Persister, PersisterCommitSaver};
use fug_types::SessionId;

/// 저장 호출 횟수를 capture 하는 test persister.
struct CountingPersister {
    save_count: Arc<StdMutex<u32>>,
}

#[derive(Debug)]
struct NeverErr;

impl std::fmt::Display for NeverErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("never")
    }
}

impl std::error::Error for NeverErr {}

#[async_trait]
impl Persister<NoCustom> for CountingPersister {
    type Error = NeverErr;

    async fn save(
        &self,
        _session_id: &SessionId,
        _commit: &Committed<AgentMessage<NoCustom>>,
    ) -> Result<(), Self::Error> {
        *self.save_count.lock().expect("poisoned") += 1;
        Ok(())
    }

    async fn load_session(
        &self,
        _session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
        Ok(Vec::new())
    }
}

#[allow(clippy::type_complexity)]
fn setup_routing_with_saver(
    save_count: Arc<StdMutex<u32>>,
) -> (
    broadcast::Sender<AgentEvent<NoCustom>>,
    mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    mpsc::Sender<RunOutcome<NoCustom>>,
    broadcast::Receiver<TaskEvent<NoCustom>>,
    mpsc::Receiver<TaskOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (tev_tx, tev_rx) = broadcast::channel(32);
    let (tout_tx, tout_rx) = mpsc::channel(32);
    let extractor = Arc::new(LastAssistantTextExtractor);
    let persister = CountingPersister { save_count };
    let saver: Arc<dyn CommitSaver<NoCustom>> = Arc::new(PersisterCommitSaver::new(
        persister,
        SessionId("routing_unit".into()),
    ));
    let handle = spawn_routing_task::<NoCustom>(
        KernelRoutingInputs {
            events: kev_rx,
            commits: kcm_rx,
            outcomes: kout_rx,
        },
        TaskRoutingOutputs {
            events_tx: tev_tx,
            outcomes_tx: tout_tx,
        },
        extractor,
        PersistenceHandlers {
            saver: Some(saver),
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, tev_rx, tout_rx, handle)
}

#[tokio::test]
async fn routing_task_with_saver_invokes_save_on_commits_arm() {
    // arrange — saver=Some 분기 의 commits arm save 회귀.
    let count = Arc::new(StdMutex::new(0u32));
    let (_kev_tx, kcm_tx, _kout_tx, _tev_rx, _tout_rx, _handle) =
        setup_routing_with_saver(count.clone());

    // act — 3 commits 발화.
    for i in 0..3 {
        let committed = Partial(AgentMessage::<NoCustom>::User(format!("msg_{i}"))).commit();
        kcm_tx.send(committed).await.expect("commits open");
    }

    // 약간 대기 — routing task 가 처리할 시간.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // assert — save 가 3회 호출.
    let actual = *count.lock().expect("poisoned");
    assert_eq!(3, actual, "saver.save called once per commit. got {actual}");
}

#[tokio::test]
async fn routing_task_with_saver_drains_pending_commits_on_events_closed() {
    // arrange — events sender drop 후 commits buffer 잔존 메시지 drain + save 회귀
    // (routing/mod.rs:135-139 의 *kernel events Closed 분기 안 commits 드레인* 자리).
    let count = Arc::new(StdMutex::new(0u32));
    let (kev_tx, kcm_tx, kout_tx, _tev_rx, _tout_rx, handle) =
        setup_routing_with_saver(count.clone());

    // act — 2 commits 발화 + events 즉시 drop (routing 이 *commits 받기 전에*
    // events Closed 감지 가능성).
    for i in 0..2 {
        let committed = Partial(AgentMessage::<NoCustom>::User(format!("m_{i}"))).commit();
        kcm_tx.send(committed).await.expect("commits open");
    }
    drop(kev_tx);
    drop(kcm_tx);
    drop(kout_tx);

    // routing task 자연 종료 + drain 완료 대기.
    let _ = timeout(Duration::from_millis(500), handle).await;

    // assert — 2 commits 모두 save 됨 (drain 경로 회귀).
    let actual = *count.lock().expect("poisoned");
    assert_eq!(
        2, actual,
        "events Closed 분기 안 commits drain 시 save 호출 — got {actual}",
    );
}

// FUG-80 — task routing 도 chat 과 동일 책임 (D2 회귀 + drain arm 회귀).

#[derive(Debug)]
struct AlwaysErr;

impl std::fmt::Display for AlwaysErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("disk full")
    }
}

impl std::error::Error for AlwaysErr {}

struct FailingPersister;

#[async_trait]
impl Persister<NoCustom> for FailingPersister {
    type Error = AlwaysErr;

    async fn save(
        &self,
        _session_id: &SessionId,
        _commit: &Committed<AgentMessage<NoCustom>>,
    ) -> Result<(), Self::Error> {
        Err(AlwaysErr)
    }

    async fn load_session(
        &self,
        _session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
        Ok(Vec::new())
    }
}

#[allow(clippy::type_complexity)]
fn setup_routing_with_failing_saver() -> (
    broadcast::Sender<AgentEvent<NoCustom>>,
    mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    mpsc::Sender<RunOutcome<NoCustom>>,
    broadcast::Receiver<TaskEvent<NoCustom>>,
    mpsc::Receiver<TaskOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (tev_tx, tev_rx) = broadcast::channel(32);
    let (tout_tx, tout_rx) = mpsc::channel(32);
    let extractor = Arc::new(LastAssistantTextExtractor);
    let saver: Arc<dyn CommitSaver<NoCustom>> = Arc::new(PersisterCommitSaver::new(
        FailingPersister,
        SessionId("routing_fail_unit".into()),
    ));
    let handle = spawn_routing_task::<NoCustom>(
        KernelRoutingInputs {
            events: kev_rx,
            commits: kcm_rx,
            outcomes: kout_rx,
        },
        TaskRoutingOutputs {
            events_tx: tev_tx,
            outcomes_tx: tout_tx,
        },
        extractor,
        PersistenceHandlers {
            saver: Some(saver),
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, tev_rx, tout_rx, handle)
}

#[tokio::test]
async fn routing_task_with_failing_saver_still_broadcasts_message_end() {
    // FUG-80 D2 — save 실패해도 task broadcast 자리 MessageEnd 진행.

    // arrange
    let (_kev_tx, kcm_tx, _kout_tx, mut tev_rx, _tout_rx, _handle) =
        setup_routing_with_failing_saver();

    // act
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed).await.expect("commits open");

    // assert
    let received = timeout(RECV_TIMEOUT, tev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("task broadcast forwards MessageEnd despite save failure");
    assert!(
        matches!(received, TaskEvent::MessageEnd { .. }),
        "save 실패해도 MessageEnd 발화. got: {:?}",
        received,
    );
}

#[tokio::test]
async fn routing_task_events_closed_drain_also_broadcasts_message_end() {
    // FUG-80 — events.Closed 분기의 commits drain 자리도 MessageEnd derive.

    // arrange
    let (kev_tx, kcm_tx, kout_tx, mut tev_rx, _tout_rx, handle) = setup_routing();

    // act — commits buffer 에 2 메시지 채움 후 events sender drop → drain arm 진입.
    let c1 = Partial(AgentMessage::<NoCustom>::User("a".into())).commit();
    let c2 = Partial(AgentMessage::<NoCustom>::User("b".into())).commit();
    kcm_tx.send(c1).await.expect("send c1");
    kcm_tx.send(c2).await.expect("send c2");

    drop(kev_tx);
    drop(kcm_tx);
    drop(kout_tx);

    let _ = timeout(Duration::from_secs(2), handle).await;

    let mut message_end_count = 0;
    while let Ok(Ok(ev)) = timeout(RECV_TIMEOUT, tev_rx.recv()).await {
        if matches!(ev, TaskEvent::MessageEnd { .. }) {
            message_end_count += 1;
        }
    }
    assert_eq!(
        2, message_end_count,
        "drain arm 자리도 commit 2건마다 MessageEnd broadcast"
    );
}

#[tokio::test]
async fn routing_task_drains_commits_before_forwarding_agent_end() {
    // FUG-80 — task 측도 chat 과 동일 회귀. AgentEnd 직전 drain 보장.

    // arrange
    let (kev_tx, kcm_tx, _kout_tx, mut tev_rx, _tout_rx, _handle) = setup_routing();

    // act
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed).await.expect("commits open");
    kev_tx
        .send(AgentEvent::AgentEnd)
        .expect("events subscriber present");

    // assert — broadcast 자리 도착 순서 기록 후 *prefix 단정*.
    let mut order: Vec<&'static str> = Vec::new();
    while let Ok(Ok(ev)) = timeout(RECV_TIMEOUT, tev_rx.recv()).await {
        match ev {
            TaskEvent::MessageEnd { .. } => order.push("MessageEnd"),
            TaskEvent::AgentEnd => order.push("AgentEnd"),
            _ => {}
        }
    }
    assert_eq!(
        vec!["MessageEnd", "AgentEnd"],
        order,
        "drain-before-AgentEnd 정책: MessageEnd 가 AgentEnd 앞에 도착",
    );
}
