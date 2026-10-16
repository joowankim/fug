//! FUG-93: file-backed resume 의 *jsonl 중복 commit 부재* 명제.
//!
//! 1차 run 의 transcript 가 디스크 jsonl 에 저장된 후, 2차 run 자리
//! `IdleChatBuilder.preload_transcript(prior)` 로 kernel actor 의 `state.
//! transcript` 사전 주입 + `start_with_text("again")` 로 후속 turn 자리.
//! 본 fix 이전 자리 `start(prompts)` path 는 *prior transcript 의 각 commit 을
//! 다시 발화* → jsonl 동일 id 중복 append. 본 fix 자리 *prior 자리 commit 발화
//! 부재* → 새 user/assistant 만 append.
//!
//! 본 명제가 회귀하면 transcript 무한 누적 + session 파일 크기 무한 증가 +
//! LLM context 오염 (FUG-93 description § 배경 자리).

use fug_loop::chat::IdleChat;
use fug_loop::chat::testing::{MockClock, drain_events_until_outcome, multi_turn_replies};
use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_types::{AgentMessage, Committed, MessageId, NoCustom, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn resume_preload_then_follow_up_appends_only_new_commits() {
    // arrange — 임시 디렉토리 + 공통 session id.
    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("resume_no_dup".into());

    // act — 1차 run: hi → "first answer". jsonl = User("hi") + Assistant("first answer") = 2 line.
    {
        let persister = JsonlPersister::new(tmpdir.path());
        let idle: IdleChat<NoCustom> = IdleChat::builder()
            .llm(multi_turn_replies(["first answer", "second answer"]))
            .clock(MockClock)
            .persister(persister)
            .session_id(session.clone())
            .build_with_persister()
            .await;
        let active = idle.start_with_text("hi").await;
        let idle = drain_events_until_outcome(active).await;
        idle.shutdown().await;
    }

    // 1차 후 jsonl 상태 snapshot — line 수 + 메시지 id 보존 자리.
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let after_first: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session 1st");
    assert_eq!(
        2,
        after_first.len(),
        "1차 후 jsonl = 2 line (User + Assistant) 기대, got: {}",
        after_first.len(),
    );
    let first_ids = collect_assistant_ids(&after_first);

    // act — 2차 run: preload(prior 2) + start_with_text("again") → "second answer".
    {
        let persister = JsonlPersister::new(tmpdir.path());
        let idle: IdleChat<NoCustom> = IdleChat::builder()
            .llm(multi_turn_replies(["second answer"]))
            .clock(MockClock)
            .persister(persister)
            .session_id(session.clone())
            .preload_transcript(after_first.clone())
            .build_with_persister()
            .await;
        // start_with_text 자리 — preload 위에 새 User("again") pending. inject_pending
        // 자리 transcript 에 push + commit 발화. preload 자리는 *spawn 시 inject*
        // 라 commits 채널 통과 부재 → save 0.
        let active = idle.start_with_text("again").await;
        let idle = drain_events_until_outcome(active).await;
        idle.shutdown().await;
    }

    // assert — jsonl = 4 line (1차 2 + 2차 follow-up 2).
    let final_transcript: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session 2nd");
    assert_eq!(
        4,
        final_transcript.len(),
        "preload + follow-up 자리 jsonl = 4 line (User1 + Assistant1 + User2 + Assistant2) \
         기대 — 본 fix 이전 자리 prior transcript 가 *중복 commit* 으로 추가 append 발생. \
         got: {}",
        final_transcript.len(),
    );

    // assert — 첫 2 line 자리 *id 보존* (prior 2 line 그대로). 본 fix 자리 prior
    // 자리 *spawn 시 transcript 사전 주입* 라 *commits 채널 통과 부재* — 디스크
    // jsonl 변경 0 — 1차 후 snapshot 과 동일 id.
    let final_assistant_ids = collect_assistant_ids(&final_transcript[..2]);
    assert_eq!(
        first_ids, final_assistant_ids,
        "prior 2 line 자리 id 보존 기대 — 본 fix 이전 자리 *동일 id 중복 append* 자리.",
    );

    // assert — line 3 자리 User("again"), line 4 자리 Assistant.
    let line3 = final_transcript[2].get();
    assert!(
        matches!(line3, AgentMessage::User(text) if text == "again"),
        "line 3 자리 User('again') 기대. got: {line3:?}",
    );
    let line4 = final_transcript[3].get();
    assert!(matches!(line4, AgentMessage::Assistant(_)), "line 4 자리 Assistant 기대");
}

fn collect_assistant_ids(transcript: &[Committed<AgentMessage<NoCustom>>]) -> Vec<MessageId> {
    transcript
        .iter()
        .filter_map(|c| match c.get() {
            AgentMessage::Assistant(a) => Some(a.id.clone()),
            _ => None,
        })
        .collect()
}
