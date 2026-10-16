//! η-2c: `Persister::save` 실패 시 `PersistErrorHandler::handle` 가 호출되는지 +
//! routing task 가 *실패 후에도 정상 진행* 하는지 e2e 회귀.
//!
//! 시나리오: 의도적으로 *항상 실패하는* `FailingPersister` + `CaptureHandler`
//! (chat-loop `testing` 의 fixture) 로 호출 캡처 → 1 turn 실행 → 캡처된 에러가
//! *user save + assistant save* 2회 발생 확인.

use async_trait::async_trait;

use fug_loop::chat::testing::{drain_events_until_outcome, single_reply, CaptureHandler, MockClock};
use fug_loop::chat::IdleChat;
use fug_kernel::Persister;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};

/// 항상 실패하는 persister — `save` 가 `FailingError` 반환.
struct FailingPersister;

#[derive(Debug)]
struct FailingError(&'static str);

impl std::fmt::Display for FailingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for FailingError {}

#[async_trait]
impl Persister<NoCustom> for FailingPersister {
    type Error = FailingError;

    async fn save(
        &self,
        _session_id: &SessionId,
        _commit: &Committed<AgentMessage<NoCustom>>,
    ) -> Result<(), Self::Error> {
        Err(FailingError("intentional save failure"))
    }

    async fn load_session(
        &self,
        _session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn persister_save_failures_invoke_error_handler_and_routing_continues() {
    // arrange — FailingPersister + CaptureHandler.
    let (handler, captured) = CaptureHandler::new();
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(single_reply("response"))
        .clock(MockClock)
        .persister(FailingPersister)
        .session_id(SessionId("fail_test".into()))
        .persist_error_handler(handler)
        .build_with_persister()
        .await;

    // act — 1 turn 실행 후 정상 종료.
    let active = idle.start_with_text("hi").await;
    let idle = drain_events_until_outcome(active).await;
    idle.shutdown().await;

    // assert — error_handler 가 호출됨. user "hi" + assistant "response" → 최소 2회.
    let messages = captured.lock().expect("poisoned").clone();
    assert!(
        messages.len() >= 2,
        "최소 2 commit 실패 (User + Assistant). got: {} 호출, {:?}",
        messages.len(),
        messages,
    );
    assert!(
        messages
            .iter()
            .all(|m| m.contains("intentional save failure")),
        "모든 캡처가 FailingError 메시지. got: {:?}",
        messages,
    );
}
