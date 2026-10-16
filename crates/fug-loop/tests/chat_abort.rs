//! mid-stream abort → outcome 의 *hard stop* 회귀.
//!
//! MockLlm 의 `with_delay` 로 각 이벤트 마다 지연 → abort 신호가 mid-stream 잡힘.
//! kernel actor 가 cancel 전파 후 outcome 발화 — Stop 의 *hard variant* (구체적
//! variant 는 kernel 내부 정책이라 `is_hard()` 만 검증, 정확 variant 검증은
//! kernel 측 회귀가 보장).

use std::time::Duration;

use fug_loop::chat::testing::{single_reply, MockClock};
use fug_loop::chat::IdleChat;
use fug_types::NoCustom;

#[tokio::test]
async fn aborting_active_chat_yields_hard_stop_outcome() {
    // arrange — 각 이벤트 10s 지연 (abort 가 mid-stream 잡도록).
    let llm = single_reply("slow text").with_delay(Duration::from_secs(10));
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(llm)
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("hi").await;

    // act — 잠시 후 abort 발동.
    tokio::time::sleep(Duration::from_millis(50)).await;
    active.abort();
    let (outcome, _idle) = tokio::time::timeout(Duration::from_secs(2), active.outcome())
        .await
        .expect("outcome arrives within timeout after abort");

    // assert — abort = hard stop.
    assert!(
        outcome.stop_reason.is_hard(),
        "abort → hard stop. got: {:?}",
        outcome.stop_reason,
    );
}
