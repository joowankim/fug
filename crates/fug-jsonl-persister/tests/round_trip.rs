//! `JsonlPersister` 통합 테스트 — 실 file system (tempdir) + public API 만.
//!
//! 본 파일이 검증하는 영역:
//! - save → load round-trip 1회 + multi-message append 순서 보존.
//! - missing session = empty vec.
//! - path traversal session id 거부.
//! - JSON escape 가 필요한 special chars round-trip.

use fug_jsonl_persister::{JsonlPersister, JsonlPersisterError};
use fug_kernel::Persister;
use fug_types::{
    AgentMessage, AssistantMessage, Committed, ContentBlock, MessageId, NoCustom, Partial,
    ProviderId, ReasoningContextBlock, ReasoningTraceBlock, SessionId, TextBlock,
};
use rstest::{fixture, rstest};
use tempfile::TempDir;

#[fixture]
fn tmpdir() -> TempDir {
    TempDir::new().expect("create tempdir")
}

#[rstest]
#[tokio::test]
async fn save_then_load_round_trips_single_user_message(tmpdir: TempDir) {
    // arrange
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("s_1".into());
    let commit = Partial(AgentMessage::<NoCustom>::User("hello".into())).commit();

    // act
    persister.save(&session, &commit).await.expect("save");
    let loaded = persister.load_session(&session).await.expect("load");

    // assert — round-trip 정확.
    assert_eq!(vec![commit], loaded);
}

#[rstest]
#[tokio::test]
async fn save_appends_multiple_messages_in_order(tmpdir: TempDir) {
    // arrange
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("s_2".into());
    let m1 = Partial(AgentMessage::<NoCustom>::User("first".into())).commit();
    let m2 = Partial(AgentMessage::<NoCustom>::User("second".into())).commit();
    let m3 = Partial(AgentMessage::<NoCustom>::User("third".into())).commit();

    // act
    persister.save(&session, &m1).await.expect("save m1");
    persister.save(&session, &m2).await.expect("save m2");
    persister.save(&session, &m3).await.expect("save m3");
    let loaded = persister.load_session(&session).await.expect("load");

    // assert — append 순서 그대로 복원.
    assert_eq!(vec![m1, m2, m3], loaded);
}

#[rstest]
#[tokio::test]
async fn load_missing_session_returns_empty_vec(tmpdir: TempDir) {
    // arrange
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("never_saved".into());

    // act
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> =
        persister.load_session(&session).await.expect("load");

    // assert — fresh session 시작과 동등 의미.
    assert!(loaded.is_empty());
}

#[rstest]
#[case::traversal_via_slash("../etc/passwd")]
#[case::slash("a/b")]
#[case::backslash("a\\b")]
#[case::empty("")]
#[case::dot_alone(".")]
#[case::dot_dot_alone("..")]
#[tokio::test]
async fn save_with_path_traversal_session_id_rejected(
    tmpdir: TempDir,
    #[case] dangerous: &str,
) {
    // arrange
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId(dangerous.into());
    let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

    // act
    let result = persister.save(&session, &commit).await;

    // assert
    assert!(matches!(
        result,
        Err(JsonlPersisterError::InvalidSessionId(_))
    ));
}

#[rstest]
#[tokio::test]
async fn save_with_double_dots_in_middle_of_session_id_accepted(tmpdir: TempDir) {
    // arrange — `chat..v2` 같이 *부분적으로 dot 을 포함하는 ID* 는 traversal 위협
    // 아님 (path separator 부재). 회귀 검출 자리.
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("chat..v2".into());
    let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

    // act
    persister.save(&session, &commit).await.expect("save accepts non-traversal dots");
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = persister
        .load_session(&session)
        .await
        .expect("load round-trip");

    // assert
    assert_eq!(vec![commit], loaded);
}

#[rstest]
#[tokio::test]
async fn save_with_special_characters_in_user_message_round_trips(tmpdir: TempDir) {
    // arrange — JSON escape 가 필요한 문자들.
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("special".into());
    let msg = "hello\nworld \"quotes\" \\ backslash\ttab 🎉";
    let commit = Partial(AgentMessage::<NoCustom>::User(msg.into())).commit();

    // act
    persister.save(&session, &commit).await.expect("save");
    let loaded = persister.load_session(&session).await.expect("load");

    // assert — JSON escaping 이 line boundary 와 충돌 없음.
    assert_eq!(vec![commit], loaded);
}

#[rstest]
#[tokio::test]
async fn load_missing_session_uses_invalid_session_id_check_when_dangerous(tmpdir: TempDir) {
    // arrange — load_session 도 path traversal 거부 (save 와 동일 검증 자리).
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("../leak".into());

    // act
    let result: Result<Vec<Committed<AgentMessage<NoCustom>>>, _> =
        persister.load_session(&session).await;

    // assert
    assert!(matches!(
        result,
        Err(JsonlPersisterError::InvalidSessionId(_))
    ));
}

// ─── FUG-112: ReasoningContext transcript 보존 정책 ───────────────────

fn assistant_with_reasoning_context() -> Committed<AgentMessage<NoCustom>> {
    let am = AssistantMessage {
        id: MessageId("m_rc".into()),
        content: vec![
            ContentBlock::Text(TextBlock {
                text: "answer".into(),
            }),
            ContentBlock::ReasoningTrace(ReasoningTraceBlock {
                text: "thinking".into(),
                signature: Some("sig".into()),
            }),
            ContentBlock::ReasoningContext(ReasoningContextBlock {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: r#"{"id":"rs_x","encrypted_content":"ENC"}"#.into(),
            }),
        ],
        stop_reason: None,
        usage: None,
    };
    Partial(AgentMessage::Assistant(am)).commit()
}

#[rstest]
#[tokio::test]
async fn default_persister_round_trips_reasoning_context_intact(tmpdir: TempDir) {
    // FUG-112 — default (persist_reasoning_context = true) 에서는 ReasoningContext
    // 자리가 jsonl 안 보존 + load 후 정확 복원.
    let persister = JsonlPersister::new(tmpdir.path());
    let session = SessionId("s_rc_default".into());
    let commit = assistant_with_reasoning_context();

    // act
    persister.save(&session, &commit).await.expect("save");
    let loaded = persister.load_session(&session).await.expect("load");

    // assert — full round-trip 정확.
    assert_eq!(vec![commit], loaded);
}

#[rstest]
#[tokio::test]
async fn opt_out_persister_strips_reasoning_context_only_preserving_text_and_trace(
    tmpdir: TempDir,
) {
    // FUG-112 — `with_persist_reasoning_context(false)` 자리: ReasoningContext
    // 자리만 strip + Text / ReasoningTrace / 다른 ContentBlock 자리 보존.
    let persister = JsonlPersister::new(tmpdir.path())
        .with_persist_reasoning_context(false);
    let session = SessionId("s_rc_optout".into());
    let commit = assistant_with_reasoning_context();

    // act
    persister.save(&session, &commit).await.expect("save");
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> =
        persister.load_session(&session).await.expect("load");

    // assert — load 후 content 자리 ReasoningContext 부재 + Text / ReasoningTrace 보존.
    assert_eq!(1, loaded.len());
    match loaded[0].get() {
        AgentMessage::Assistant(am) => {
            assert_eq!(2, am.content.len(), "ReasoningContext 자리만 strip");
            assert!(matches!(&am.content[0], ContentBlock::Text(_)));
            assert!(matches!(&am.content[1], ContentBlock::ReasoningTrace(_)));
            assert!(
                !am.content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::ReasoningContext(_))),
                "ReasoningContext 자리 jsonl 안 부재",
            );
        }
        other => panic!("expected Assistant, got {other:?}"),
    }
}

#[rstest]
#[tokio::test]
async fn opt_out_persister_preserves_non_assistant_messages_intact(tmpdir: TempDir) {
    // FUG-112 — `with_persist_reasoning_context(false)` 자리도 User / ToolResult
    // / Custom variant 영향 0. AssistantMessage 의 content vec 만 strip.
    let persister = JsonlPersister::new(tmpdir.path())
        .with_persist_reasoning_context(false);
    let session = SessionId("s_rc_nonasst".into());
    let user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

    // act
    persister.save(&session, &user).await.expect("save user");
    let loaded = persister.load_session(&session).await.expect("load");

    // assert — User 자리 그대로 보존.
    assert_eq!(vec![user], loaded);
}
