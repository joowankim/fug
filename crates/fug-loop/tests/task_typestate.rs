//! typestate 의 *valid runtime flow* 회귀 — builder → idle → active → outcome →
//! idle → shutdown 의 round-trip 이 *컴파일 + 런타임* 모두 통과.
//!
//! *invalid flow* (use-after-move 등) 의 컴파일 차단은 doctest `compile_fail` 가
//! 보장 (idle.rs / active.rs / builder.rs 의 pub item doc).

use fug_loop::task::IdleTask;
use fug_loop::task::testing::{MockClock, single_reply};
use fug_types::NoCustom;

#[tokio::test]
async fn idle_active_outcome_round_trip_returns_to_idle() {
    // arrange — Mock LLM 으로 단일 텍스트 응답.
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .build()
        .await;

    // act — idle → active → outcome → idle.
    let active = idle.start_with_text("compute X").await;
    let (outcome, idle_again) = active.outcome().await;

    // assert — outcome 의 extracted 가 Some("done").
    assert_eq!(Some("done".to_string()), outcome.extracted);
    // assert — 복귀된 idle 로 shutdown 호출 가능.
    idle_again.shutdown().await;
}
