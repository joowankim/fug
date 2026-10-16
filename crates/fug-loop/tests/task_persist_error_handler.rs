//! θ-2a (FUG-34) — `PersistErrorHandler` 통합 회귀 (Q10).
//!
//! `Persister::save` 가 항상 Err 반환하는 경우, custom `PersistErrorHandler` 가
//! 호출되고 *루프 진행 계속* (events / outcome 정상 도착). ground-truth § 6
//! errors-as-data 정합 — save 실패는 *데이터*, 루프 차단 0.

use async_trait::async_trait;
use fug_kernel::Persister;
use fug_loop::task::testing::{drain_events_and_outcome, single_reply, CaptureHandler, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};

/// 항상 Err 반환하는 test persister — `PersistErrorHandler::handle` 호출 회귀 fixture.
struct FailingPersister;

#[derive(Debug, thiserror::Error)]
#[error("intentional save fail")]
struct FailErr;

#[async_trait]
impl Persister<NoCustom> for FailingPersister {
    type Error = FailErr;

    async fn save(
        &self,
        _session_id: &SessionId,
        _commit: &Committed<AgentMessage<NoCustom>>,
    ) -> Result<(), Self::Error> {
        Err(FailErr)
    }

    async fn load_session(
        &self,
        _session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn save_failure_invokes_error_handler_and_continues_loop() {
    // arrange — FailingPersister + CaptureHandler.
    let (handler, captured) = CaptureHandler::new();
    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(single_reply("ok"))
        .clock(MockClock)
        .persister(FailingPersister)
        .session_id(SessionId("fail_session".into()))
        .persist_error_handler(handler)
        .build_with_persister()
        .await;

    // act — 정상 1 turn 실행. save 가 매 commit 마다 Err → handler 호출. routing
    // loop 는 *계속 진행* → outcome 정상 도착.
    let active = idle.start_with_text("hi").await;
    let (outcome, idle) = drain_events_and_outcome(active).await;
    idle.shutdown().await;

    // assert (1) — outcome 이 정상 도착 (루프 차단 없음 = § 6 errors-as-data).
    assert_eq!(Some("ok".to_string()), outcome.extracted);

    // assert (2) — handler 가 최소 1회 호출됨 (user commit + assistant commit
    // 두 자리 모두 save 시도 → 2회 Err → handler 2회 호출 기대).
    let messages = captured.lock().expect("mutex poisoned");
    assert!(
        !messages.is_empty(),
        "handler 가 최소 1회 호출. messages: {:?}",
        *messages,
    );
    assert!(
        messages.iter().all(|m| m.contains("intentional save fail")),
        "handler 가 받은 error 메시지가 FailErr Display 결과 포함. got: {:?}",
        *messages,
    );
}
