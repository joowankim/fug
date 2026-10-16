//! `ActiveChat::follow_up(message)` + `follow_up_text(text)` 회귀 — pub API
//! 진입점 (mid-run injection 흐름의 *chat-loop 측 channel send* 자리).
//!
//! turn boundary 의 실 inject 시점은 *kernel 책임* (ζ-5b/d, mid-run mailbox).
//! 본 자리는 *channel send OK* + *typestate 정합* 만 검증 — chat-loop 가
//! `KernelCommand::FollowUp` 까지 전달하는 thin pass-through.
//!
//! `follow_up_text` 가 `follow_up(Partial<User>.commit())` 호출 — 단일 test 로
//! 둘 다 cover.

use fug_loop::chat::testing::{drain_events_until_outcome, single_reply, MockClock};
use fug_loop::chat::IdleChat;
use fug_types::NoCustom;

#[tokio::test]
async fn follow_up_text_during_active_run_succeeds() {
    // arrange — single_reply (자연 종료).
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("first turn").await;

    // act — Soft stop 후 follow-up queue enqueue. channel send 만 검증.
    let result = active.follow_up_text("follow-up payload").await;

    // assert
    assert!(
        result.is_ok(),
        "follow_up_text channel send 성공. got: {:?}",
        result
    );

    // outcome 대기 + idle 복귀 (자연 종료).
    let _idle = drain_events_until_outcome(active).await;
}
