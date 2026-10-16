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
    ChatRoutingOutputs, PersistenceHandlers, broadcast_run_ended, spawn_routing_task,
    translate_event,
};
use crate::chat::event::ChatEvent;
use fug_types::Stop;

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
fn translate_agent_start_maps_to_chat_agent_start() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::AgentStart;

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(Some(ChatEvent::AgentStart), chat_ev);
}

#[rstest]
fn translate_turn_start_preserves_idx() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::TurnStart { turn_idx: 3 };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(Some(ChatEvent::TurnStart { turn_idx: 3 }), chat_ev);
}

#[rstest]
fn translate_message_start_passes_message_ref(sample_partial_ref: MessageRef<NoCustom>) {
    // arrange
    let ev = AgentEvent::MessageStart {
        message: sample_partial_ref.clone(),
    };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(ChatEvent::MessageStart {
            message: sample_partial_ref
        }),
        chat_ev,
    );
}

#[rstest]
fn translate_assistant_update_passes_message_ref(sample_partial_ref: MessageRef<NoCustom>) {
    // arrange
    let ev = AgentEvent::AssistantUpdate {
        message: sample_partial_ref.clone(),
    };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(ChatEvent::AssistantUpdate {
            message: sample_partial_ref
        }),
        chat_ev,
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
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(Some(ChatEvent::MessageEnd { message: msg_ref }), chat_ev);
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
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(ChatEvent::ToolStart {
            call_id: ToolCallId("c_1".into()),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }),
        chat_ev,
    );
}

#[rstest]
fn translate_tool_update_passes_call_id() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::ToolUpdate {
        call_id: ToolCallId("c_1".into()),
    };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(ChatEvent::ToolUpdate {
            call_id: ToolCallId("c_1".into())
        }),
        chat_ev,
    );
}

#[rstest]
fn translate_tool_end_passes_call_id_and_outcome() {
    // FUG-91 Q6 — chat routing 의 AgentEvent::ToolEnd { outcome: Err { summary } }
    // 자리 ChatEvent::ToolEnd { outcome: Err { summary } } 통과. summary 자리
    // raw payload 보존 (Application 까지 손실 부재).
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::ToolEnd {
        call_id: ToolCallId("c_1".into()),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"execution","msg":"boom"}"#.into(),
        },
    };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(
        Some(ChatEvent::ToolEnd {
            call_id: ToolCallId("c_1".into()),
            outcome: ToolOutcome::Err {
                summary: r#"{"error":"execution","msg":"boom"}"#.into(),
            },
        }),
        chat_ev,
    );
}

#[rstest]
fn translate_turn_end_preserves_idx() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::TurnEnd { turn_idx: 5 };

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(Some(ChatEvent::TurnEnd { turn_idx: 5 }), chat_ev);
}

#[rstest]
fn translate_agent_end_maps_to_chat_agent_end() {
    // arrange
    let ev: AgentEvent<NoCustom> = AgentEvent::AgentEnd;

    // act
    let chat_ev = translate_event(ev);

    // assert
    assert_eq!(Some(ChatEvent::AgentEnd), chat_ev);
}

// ---------- routing_task end-to-end (real channels) ----------

/// Helper — 4 kernel + 2 chat channel 페어 생성 + routing task spawn.
#[allow(clippy::type_complexity)] // test-only fixture, 6-tuple 의 의미가 명확해 alias 비용 > 가치.
fn setup_routing() -> (
    broadcast::Sender<AgentEvent<NoCustom>>,
    mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    mpsc::Sender<RunOutcome<NoCustom>>,
    broadcast::Receiver<ChatEvent<NoCustom>>,
    mpsc::Receiver<RunOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (cev_tx, cev_rx) = broadcast::channel(32);
    let (cout_tx, cout_rx) = mpsc::channel(32);
    let handle = spawn_routing_task::<NoCustom>(
        kev_rx,
        kcm_rx,
        kout_rx,
        ChatRoutingOutputs {
            events_tx: cev_tx,
            outcomes_tx: cout_tx,
        },
        PersistenceHandlers {
            saver: None,
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, cev_rx, cout_rx, handle)
}

#[tokio::test]
async fn routing_task_forwards_kernel_event_to_chat_broadcast() {
    // arrange
    let (kev_tx, _kcm_tx, _kout_tx, mut cev_rx, _cout_rx, _handle) = setup_routing();

    // act — kernel events 측에 발화.
    kev_tx
        .send(AgentEvent::TurnStart { turn_idx: 1 })
        .expect("subscriber present");
    let received = timeout(RECV_TIMEOUT, cev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("chat broadcast forwards event");

    // assert
    assert_eq!(ChatEvent::TurnStart { turn_idx: 1 }, received);
}

#[tokio::test]
async fn routing_task_commits_arm_derives_message_end_chat_event() {
    // FUG-80: docs/concept/03-channels.md:76 의 *"loop의 routing task가 commits 채널에서
    // 받은 Commit을 보고 MessageEnd 이벤트를 derive해서 events broadcast로 fan-out"*
    // 설계 그대로 — commits arm 진입 자리 ChatEvent::MessageEnd { Committed } 가 chat
    // broadcast 로 1회 발화.

    // arrange
    let (_kev_tx, kcm_tx, _kout_tx, mut cev_rx, _cout_rx, _handle) = setup_routing();

    // act — commits 발화.
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed.clone()).await.expect("commits open");

    // assert — ChatEvent::MessageEnd { Committed } 가 broadcast 로 발화.
    let received = timeout(RECV_TIMEOUT, cev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("chat broadcast forwards MessageEnd");
    match received {
        ChatEvent::MessageEnd {
            message: MessageRef::Committed(arc),
        } => match arc.get() {
            AgentMessage::User(text) => assert_eq!("hi", text),
            other => panic!("expected User in Committed, got {other:?}"),
        },
        other => panic!("expected ChatEvent::MessageEnd Committed, got {other:?}"),
    }
}

// routing_task_forwards_kernel_outcome — `RunOutcome` 가 `#[non_exhaustive]`
// + 외부 생성자 없음 → 단위 테스트에서 *RunOutcome 생성 불가*. commit 6 의
// 통합 테스트 (`tests/happy_path.rs`) 가 kernel actor 자연 발화 경유로 검증.
//
// FUG-86: outcomes arm 의 `ChatEvent::RunEnded` broadcast 동작 자리는 같은
// 이유로 *RunOutcome 단위 test 불가*. broadcast 책임만 분리한 `broadcast_run_ended`
// helper 의 단위 test 로 우회 — 두 arm (정상 + drain) 자리 모두 helper 호출
// 1 라인이므로 helper 회귀 + 코드 grep 으로 *호출 자리 누락 0* 보장.

#[tokio::test]
async fn broadcast_run_ended_sends_chat_event_with_stop_payload() {
    // FUG-86 — kernel outcomes arm 에서 호출하는 broadcast helper 의 단위 회귀.
    // Stop variant 자체가 ChatEvent::RunEnded 로 그대로 흘러 사용자 환경에
    // 도달함을 강제 (시각화 layer 가 분류 결정).
    // arrange
    let (tx, mut rx) = broadcast::channel::<ChatEvent<NoCustom>>(8);
    let stop = Stop::StreamError {
        msg: "gemini 400".into(),
    };

    // act
    broadcast_run_ended::<NoCustom>(&stop, &tx);

    // assert
    let received = rx.try_recv().expect("event broadcast");
    assert_eq!(ChatEvent::RunEnded { stop }, received);
}

#[tokio::test]
async fn broadcast_run_ended_silently_skips_when_no_subscriber() {
    // FUG-86 — broadcast 의 lossy 정책 회귀 (subscriber 부재 시 send Err 무시).
    // 다른 chat broadcast 호출 자리 정합 패턴.
    // arrange — receiver 없이 sender 만 보유.
    let (tx, _rx) = broadcast::channel::<ChatEvent<NoCustom>>(8);
    drop(_rx);
    let stop = Stop::NoToolCalls;

    // act — panic 없이 정상 종료해야.
    broadcast_run_ended::<NoCustom>(&stop, &tx);
}

#[tokio::test]
async fn routing_task_exits_when_all_kernel_senders_dropped() {
    // arrange
    let (kev_tx, kcm_tx, kout_tx, _cev_rx, _cout_rx, handle) = setup_routing();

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

// η-2c — `events.Closed → commits drain` 경로 + saver=Some 의 inline save 분기.

use async_trait::async_trait;
use fug_kernel::{CommitSaver, Persister, PersisterCommitSaver};
use fug_types::SessionId;
use std::sync::Mutex;

/// 저장 호출 횟수를 capture 하는 test persister.
struct CountingPersister {
    save_count: Arc<Mutex<u32>>,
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

#[allow(clippy::type_complexity)] // test-only fixture, 6-tuple 의 의미가 명확.
fn setup_routing_with_saver(
    save_count: Arc<Mutex<u32>>,
) -> (
    broadcast::Sender<AgentEvent<NoCustom>>,
    mpsc::Sender<Committed<AgentMessage<NoCustom>>>,
    mpsc::Sender<RunOutcome<NoCustom>>,
    broadcast::Receiver<ChatEvent<NoCustom>>,
    mpsc::Receiver<RunOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (cev_tx, cev_rx) = broadcast::channel(32);
    let (cout_tx, cout_rx) = mpsc::channel(32);

    let persister = CountingPersister { save_count };
    let saver: Arc<dyn CommitSaver<NoCustom>> = Arc::new(PersisterCommitSaver::new(
        persister,
        SessionId("unit_test".into()),
    ));

    let handle = spawn_routing_task::<NoCustom>(
        kev_rx,
        kcm_rx,
        kout_rx,
        ChatRoutingOutputs {
            events_tx: cev_tx,
            outcomes_tx: cout_tx,
        },
        PersistenceHandlers {
            saver: Some(saver),
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, cev_rx, cout_rx, handle)
}

#[tokio::test]
async fn routing_task_with_saver_invokes_save_on_commits_arm() {
    // arrange — saver=Some 분기.
    let count = Arc::new(Mutex::new(0u32));
    let (_kev_tx, kcm_tx, _kout_tx, _cev_rx, _cout_rx, _handle) =
        setup_routing_with_saver(count.clone());

    // act — commit 2회 → inline save 분기 호출.
    let c1 = Partial(AgentMessage::<NoCustom>::User("a".into())).commit();
    let c2 = Partial(AgentMessage::<NoCustom>::User("b".into())).commit();
    kcm_tx.send(c1).await.expect("send c1");
    kcm_tx.send(c2).await.expect("send c2");

    // routing task 가 commits 를 처리할 시간 부여.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // assert — 2회 save 호출.
    let final_count = *count.lock().expect("poisoned");
    assert_eq!(2, final_count, "inline save: 2 commits = 2 save 호출");
}

#[tokio::test]
async fn routing_task_drains_remaining_commits_when_events_closed_first() {
    // arrange — saver=Some + 이미 buffered commits 가 있는 상태에서 events drop.
    let count = Arc::new(Mutex::new(0u32));
    let (kev_tx, kcm_tx, kout_tx, _cev_rx, _cout_rx, handle) =
        setup_routing_with_saver(count.clone());

    // act — commits buffer 에 2 메시지 채움 후 *events 먼저 drop*.
    // events.Closed 분기 진입 → inner drain loop 가 남은 commits 처리.
    let c1 = Partial(AgentMessage::<NoCustom>::User("a".into())).commit();
    let c2 = Partial(AgentMessage::<NoCustom>::User("b".into())).commit();
    kcm_tx.send(c1).await.expect("send c1");
    kcm_tx.send(c2).await.expect("send c2");

    // 모든 sender drop — events.Closed → commits drain → outcomes drain → break.
    drop(kev_tx);
    drop(kcm_tx);
    drop(kout_tx);

    // routing task 자연 종료 대기.
    let join_result = timeout(Duration::from_secs(2), handle).await;
    assert!(join_result.is_ok(), "routing task 종료");

    // assert — events.Closed 분기의 *commits drain* 이 2 commit 모두 save 호출.
    let final_count = *count.lock().expect("poisoned");
    assert_eq!(
        2, final_count,
        "events.Closed 후 commits 잔존 2건 모두 saver 호출"
    );
}

// FUG-80 — `save_commit` 가 실패해도 ChatEvent::MessageEnd 는 broadcast (D2).
// UI 측이 에러 표시는 별 경로 (PersistErrorHandler), 메시지 자체는 표시 계속.

#[derive(Debug)]
struct AlwaysErr;

impl std::fmt::Display for AlwaysErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("disk full")
    }
}

impl std::error::Error for AlwaysErr {}

/// 모든 save 자리 Err 반환하는 test persister — D2 의 "save 실패해도 broadcast 진행"
/// 회귀 보호.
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
    broadcast::Receiver<ChatEvent<NoCustom>>,
    mpsc::Receiver<RunOutcome<NoCustom>>,
    JoinHandle<()>,
) {
    let (kev_tx, kev_rx) = broadcast::channel(32);
    let (kcm_tx, kcm_rx) = mpsc::channel(32);
    let (kout_tx, kout_rx) = mpsc::channel(32);
    let (cev_tx, cev_rx) = broadcast::channel(32);
    let (cout_tx, cout_rx) = mpsc::channel(32);

    let saver: Arc<dyn CommitSaver<NoCustom>> = Arc::new(PersisterCommitSaver::new(
        FailingPersister,
        SessionId("unit_test".into()),
    ));

    let handle = spawn_routing_task::<NoCustom>(
        kev_rx,
        kcm_rx,
        kout_rx,
        ChatRoutingOutputs {
            events_tx: cev_tx,
            outcomes_tx: cout_tx,
        },
        PersistenceHandlers {
            saver: Some(saver),
            error_handler: fug_kernel::default_handler(),
        },
    );
    (kev_tx, kcm_tx, kout_tx, cev_rx, cout_rx, handle)
}

#[tokio::test]
async fn routing_task_with_failing_saver_still_broadcasts_message_end() {
    // FUG-80 D2 — save 실패 자리 broadcast 진행. UI 측 에러 surface 는 별 경로
    // (PersistErrorHandler). 메시지 자체는 화면에 표시 계속.

    // arrange
    let (_kev_tx, kcm_tx, _kout_tx, mut cev_rx, _cout_rx, _handle) =
        setup_routing_with_failing_saver();

    // act — commit 1건 발화 — save 자리 Err 반환.
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed).await.expect("commits open");

    // assert — broadcast 자리에 ChatEvent::MessageEnd 도착 (save 실패 무관).
    let received = timeout(RECV_TIMEOUT, cev_rx.recv())
        .await
        .expect("recv within timeout")
        .expect("chat broadcast forwards MessageEnd despite save failure");
    assert!(
        matches!(received, ChatEvent::MessageEnd { .. }),
        "save 실패해도 MessageEnd 발화. got: {:?}",
        received,
    );
}

#[tokio::test]
async fn routing_task_events_closed_drain_also_broadcasts_message_end() {
    // FUG-80 — events.Closed 분기의 *commits drain* 자리도 MessageEnd derive.
    // commits arm 과 drain arm 양쪽 모두 fix 필요 (planning § 알고리즘).

    // arrange — saver=None, events 먼저 drop 시나리오.
    let (kev_tx, kcm_tx, kout_tx, mut cev_rx, _cout_rx, handle) = setup_routing();

    // act — commits buffer 에 2 메시지 채움 후 events sender drop → drain arm 진입.
    let c1 = Partial(AgentMessage::<NoCustom>::User("a".into())).commit();
    let c2 = Partial(AgentMessage::<NoCustom>::User("b".into())).commit();
    kcm_tx.send(c1).await.expect("send c1");
    kcm_tx.send(c2).await.expect("send c2");

    drop(kev_tx);
    drop(kcm_tx);
    drop(kout_tx);

    // routing task 자연 종료 대기.
    let join_result = timeout(Duration::from_secs(2), handle).await;
    assert!(join_result.is_ok(), "routing task 종료");

    // assert — drain 자리에서 발화한 ChatEvent::MessageEnd 2건 모두 도착.
    let mut message_end_count = 0;
    while let Ok(Ok(ev)) = timeout(RECV_TIMEOUT, cev_rx.recv()).await {
        if matches!(ev, ChatEvent::MessageEnd { .. }) {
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
    // FUG-80 — AgentEnd 도착 자리 *commits buffer 먼저 drain* 후 forward 회귀.
    // subscriber 가 AgentEnd 자리에 stream 종료하므로 MessageEnd 가 AgentEnd 뒤로
    // 밀리면 *영구 누락*. 본 회귀가 drain-before-AgentEnd 정책 (`routing_loop` 의
    // AgentEnd 분기 안 helper 호출) 보호.

    // arrange
    let (kev_tx, kcm_tx, _kout_tx, mut cev_rx, _cout_rx, _handle) = setup_routing();

    // act — commits 먼저 buffer 에 채움, 직후 events 측에 AgentEnd 발화.
    let committed = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
    kcm_tx.send(committed).await.expect("commits open");
    kev_tx
        .send(AgentEvent::AgentEnd)
        .expect("events subscriber present");

    // assert — broadcast 자리 도착 순서를 기록 후 *prefix 단정*. 두 이벤트가
    // 정확한 순서 (MessageEnd, AgentEnd) 로 도착하면 정책 보장.
    let mut order: Vec<&'static str> = Vec::new();
    while let Ok(Ok(ev)) = timeout(RECV_TIMEOUT, cev_rx.recv()).await {
        match ev {
            ChatEvent::MessageEnd { .. } => order.push("MessageEnd"),
            ChatEvent::AgentEnd => order.push("AgentEnd"),
            _ => {}
        }
    }
    assert_eq!(
        vec!["MessageEnd", "AgentEnd"],
        order,
        "drain-before-AgentEnd 정책: MessageEnd 가 AgentEnd 앞에 도착",
    );
}
