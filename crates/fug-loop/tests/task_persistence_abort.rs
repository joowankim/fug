//! θ-2a (FUG-34) — drain-before-outcome 의 *abort 경로* 회귀 (Q8).
//!
//! mid-stream abort → outcome (`stop_reason: ExternalAbort`) 도달 시점에
//! abort 시점까지의 모든 commit 이 jsonl 에 보유 — *heavy cleanup 강제* 의
//! abort 경로 회귀 가드.
//!
//! abort 시점 commit = user message (start_with_text 가 A1 setup 에서 commit) +
//! kernel 이 cancel 직전 commit 한 부분 (보통 0개, mock 의 delay 동안 abort).
//! 본 테스트는 user commit 의 *outcome 도달 시점 영속화 완료* 회귀.

use std::time::Duration;

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_loop::task::testing::{single_reply, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn aborting_task_persists_commits_before_outcome_returns() {
    // arrange — 각 LLM 이벤트 10s 지연 (abort 가 mid-stream 잡도록).
    // user commit 은 start_with_text 시점에 발화 → routing 에 도착 → save.
    // abort 후 kernel 이 outcome 발화. outcome().await 반환 시점에 user commit
    // 이 jsonl 에 *반드시* 보유 (drain-before-outcome 강제).
    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("abort_test".into());
    let persister = JsonlPersister::new(tmpdir.path());

    let llm = single_reply("never reaches").with_delay(Duration::from_secs(10));
    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(llm)
        .clock(MockClock)
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;
    let active = idle.start_with_text("compute X").await;

    // act — 50ms 후 abort, outcome 대기.
    tokio::time::sleep(Duration::from_millis(50)).await;
    active.abort();
    let (outcome, _idle) = tokio::time::timeout(Duration::from_secs(2), active.outcome())
        .await
        .expect("outcome arrives within timeout after abort");

    // assert (1) — abort = hard stop.
    assert!(
        outcome.run_outcome.stop_reason.is_hard(),
        "abort → hard stop. got: {:?}",
        outcome.run_outcome.stop_reason,
    );

    // assert (2) — drain-before-outcome 강제 — outcome 도달 시점 jsonl 에 user
    // commit 보유. shutdown 호출 *전* readback.
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    // user commit 은 *반드시* 보유 (start_with_text 의 prompt commit). abort 가
    // assistant body 도달 전 잡혀 assistant commit 부재 가능 (mock 의 delay 와
    // abort 의 race).
    assert!(
        !loaded.is_empty(),
        "drain-before-outcome 강제 — 최소 user commit 보유. got empty.",
    );
    assert!(
        matches!(loaded[0].get(), AgentMessage::User(text) if text == "compute X"),
        "첫 메시지: User('compute X'). got: {:?}",
        loaded[0].get(),
    );
}
