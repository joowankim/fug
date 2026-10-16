//! η-2c: chat session 1 turn → jsonl 파일에 user + assistant 메시지가 저장
//! 되는지 e2e 회귀.

use fug_loop::chat::testing::{drain_events_until_outcome, single_reply, MockClock};
use fug_loop::chat::IdleChat;
use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn one_turn_session_saves_user_and_assistant_messages_to_jsonl() {
    // arrange — 임시 디렉토리 + jsonl persister + session id.
    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("save_test".into());
    let persister = JsonlPersister::new(tmpdir.path());

    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(single_reply("hello back!"))
        .clock(MockClock)
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;

    // act — start_with_text → drain events → shutdown.
    let active = idle.start_with_text("hi").await;
    let idle = drain_events_until_outcome(active).await;
    idle.shutdown().await;

    // assert — jsonl 파일에 user + assistant 둘 다 저장됨.
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    // user "hi" + assistant "hello back!" — 2 메시지.
    assert_eq!(2, loaded.len(), "user + assistant = 2 메시지");
    assert!(
        matches!(loaded[0].get(), AgentMessage::User(text) if text == "hi"),
        "첫 메시지: User('hi'). got: {:?}",
        loaded[0].get(),
    );
    assert!(
        matches!(loaded[1].get(), AgentMessage::Assistant(_)),
        "두 번째 메시지: Assistant. got: {:?}",
        loaded[1].get(),
    );
}
