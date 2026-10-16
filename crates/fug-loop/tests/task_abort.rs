//! mid-stream abort → outcome 의 *hard stop* 회귀.
//!
//! MockLlm 의 `with_delay` 로 각 이벤트 마다 지연 → abort 신호가 mid-stream 잡힘.
//! kernel actor 가 cancel 전파 후 outcome 발화. T-3 의 *주 표면* (cancellation-first)
//! 검증.

use std::time::Duration;

use fug_loop::task::IdleTask;
use fug_loop::task::testing::{MockClock, single_reply};
use fug_types::NoCustom;

#[tokio::test]
async fn aborting_active_task_yields_hard_stop_outcome() {
    // arrange — 각 이벤트 10s 지연 (abort 가 mid-stream 잡도록).
    let llm = single_reply("slow text").with_delay(Duration::from_secs(10));
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(llm)
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("compute X").await;

    // act — 잠시 후 abort 발동.
    tokio::time::sleep(Duration::from_millis(50)).await;
    active.abort();
    let (outcome, _idle) = tokio::time::timeout(Duration::from_secs(2), active.outcome())
        .await
        .expect("outcome arrives within timeout after abort");

    // assert — abort = hard stop.
    assert!(
        outcome.run_outcome.stop_reason.is_hard(),
        "abort → hard stop. got: {:?}",
        outcome.run_outcome.stop_reason,
    );
    // assert — abort 직후 final assistant 메시지 부재 → extracted = None.
    // (Mock 이 *MessageStart* 만 발화하고 본문 도달 전 abort 이라 assistant text 0.)
    assert!(
        outcome.extracted.is_none(),
        "abort 시 final assistant text 부재 → extracted = None. got: {:?}",
        outcome.extracted,
    );
}
