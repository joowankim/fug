//! θ-2a (FUG-34) — task-loop 의 Persister 통합 회귀.
//!
//! Mock 1 turn + jsonl persister wiring → shutdown 후 jsonl 파일 readback 에
//! user + assistant 두 메시지 보유 확인 (commits arm save + events Closed 분기
//! drain save 의 통합 회귀).
//!
//! commit 5 에서 *outcome 직후 readback* (drain-before-outcome 회귀) 가 본 파일
//! 의 별 case 로 추가 예정 — 본 commit 시점은 *shutdown drain* 만 회귀 가드.

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_loop::task::testing::{drain_events_and_outcome, single_reply, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn one_turn_task_saves_user_and_assistant_to_jsonl_after_shutdown() {
    // arrange — 임시 디렉토리 + jsonl persister + session id.
    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("save_test".into());
    let persister = JsonlPersister::new(tmpdir.path());

    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;

    // act — start_with_text → drain events + outcome → shutdown (commits 영속화 완료).
    let active = idle.start_with_text("compute X").await;
    let (outcome, idle) = drain_events_and_outcome(active).await;
    idle.shutdown().await;

    // assert (1) — outcome 의 extracted 가 single_reply 의 text.
    assert_eq!(Some("done".to_string()), outcome.extracted);

    // assert (2) — jsonl 파일에 user + assistant 둘 다 저장됨.
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    assert_eq!(2, loaded.len(), "user + assistant = 2 메시지");
    assert!(
        matches!(loaded[0].get(), AgentMessage::User(text) if text == "compute X"),
        "첫 메시지: User('compute X'). got: {:?}",
        loaded[0].get(),
    );
    assert!(
        matches!(loaded[1].get(), AgentMessage::Assistant(_)),
        "두 번째 메시지: Assistant. got: {:?}",
        loaded[1].get(),
    );
}

#[tokio::test]
async fn one_turn_task_saves_user_and_assistant_immediately_after_outcome() {
    // arrange — outcome 시점 *drain-before-outcome 강제* 회귀 (Q6).
    // shutdown 호출 전에 readback 해도 모든 commit 이 영속화됐는지 확인.
    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("outcome_immediate".into());
    let persister = JsonlPersister::new(tmpdir.path());

    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;

    // act — outcome 도달 즉시 (shutdown 안 함) readback.
    let active = idle.start_with_text("compute X").await;
    let (_outcome, _idle) = drain_events_and_outcome(active).await;
    // _idle 보유 = kernel actor / routing task 계속 alive. shutdown 호출 안 함.

    // assert — drain-before-outcome 강제로 outcome 도달 시점 = 모든 commit 영속화 완료.
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    assert_eq!(
        2,
        loaded.len(),
        "drain-before-outcome 강제로 outcome 도달 시점 = 모든 commit 영속화 완료. \
         읽은 메시지: {loaded:?}",
    );
    assert!(matches!(loaded[0].get(), AgentMessage::User(text) if text == "compute X"));
    assert!(matches!(loaded[1].get(), AgentMessage::Assistant(_)));
}

#[tokio::test]
async fn no_persister_branch_keeps_drain_only_behavior() {
    // arrange — `.persister(...)` 호출 없음 → P = NoPersister default → build() 분기.
    // 회귀 가드: θ-1 기존 동작 (commits 드레인만) 이 build_with_persister 진화 후에도
    // 보존.
    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(single_reply("answer"))
        .clock(MockClock)
        .build() // NoPersister 분기 (build_with_persister 가 아님)
        .await;

    // act
    let active = idle.start_with_text("compute X").await;
    let (outcome, idle) = drain_events_and_outcome(active).await;
    idle.shutdown().await;

    // assert — outcome 정상, persister 부재라 영속화 자체 없음.
    assert_eq!(Some("answer".to_string()), outcome.extracted);
}
