//! idle → start → outcome → idle 재사용 후 2nd start 의 회귀.
//!
//! 같은 actor / channels / routing task 가 *복수 run* 처리. outcome 이 self 소비
//! 후 fresh IdleChat 반환 — internal field 모두 재사용 (재spawn 없음).

use fug_loop::chat::testing::{multi_turn_replies, MockClock};
use fug_loop::chat::IdleChat;
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn idle_can_be_reused_for_subsequent_turn() {
    // arrange — 2 turn 응답 스크립트.
    let llm = multi_turn_replies(["first reply", "second reply"]);
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(llm)
        .clock(MockClock)
        .build()
        .await;

    // act — turn 1.
    let active1 = idle.start_with_text("first prompt").await;
    let (outcome1, idle_again) = active1.outcome().await;

    // act — turn 2 (idle 재사용).
    let active2 = idle_again.start_with_text("second prompt").await;
    let (outcome2, _idle) = active2.outcome().await;

    // assert — 두 turn 모두 정상 outcome (NoToolCalls — assistant 가 tool call 없이 reply).
    assert!(
        matches!(outcome1.stop_reason, Stop::NoToolCalls),
        "turn 1 → NoToolCalls. got: {:?}",
        outcome1.stop_reason,
    );
    assert!(
        matches!(outcome2.stop_reason, Stop::NoToolCalls),
        "turn 2 → NoToolCalls. got: {:?}",
        outcome2.stop_reason,
    );
}
