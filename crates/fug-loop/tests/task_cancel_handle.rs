//! `ActiveTask::cancel_handle()` 회귀 — pub API 진입점 (`CancellationToken` 의
//! parent-task move 가능 자리).
//!
//! fug-tools::subagent 통합 자리 (FUG-35) 가 본 메서드 첫 호출자 — 단 *별 crate
//! scope* 라 fug-loop 측 cover 0. 본 자리 회귀.

use std::time::Duration;

use fug_loop::task::testing::{single_reply, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn cancel_handle_returns_clonable_token() {
    // arrange
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("compute X").await;

    // act — handle clone (별 task 에 move 가능 자리 시뮬).
    let handle = active.cancel_handle();
    let _handle_clone = handle.clone();

    // assert — 호출 자체 OK (compile + no panic). outcome 자연 종료.
    let (_outcome, _idle) = active.outcome().await;
}

#[tokio::test]
async fn cancel_handle_from_spawned_task_triggers_external_abort() {
    // arrange — slow LLM (10s delay) + cancel handle clone → 별 task move.
    // fug-tools/tests/abort_propagation.rs 의 *parent cancel → sub abort 전파*
    // 패턴 정합 — fug-loop::task 측 cover 자리.
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(single_reply("never reached").with_delay(Duration::from_secs(10)))
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("compute X").await;
    let handle = active.cancel_handle();

    // act — 100ms 후 별 task 자리 cancel 발동.
    let aborter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.cancel();
    });
    let (outcome, _idle) = tokio::time::timeout(Duration::from_secs(3), active.outcome())
        .await
        .expect("outcome arrives within 3s after external cancel");
    let _ = aborter.await;

    // assert — hard stop variant 자리 (kernel mid-stream cancel 처리 디테일 결정).
    assert!(
        outcome.run_outcome.stop_reason.is_hard(),
        "cancel via cloned handle → hard stop. got: {:?}",
        outcome.run_outcome.stop_reason,
    );
    // wire vocab 회귀 — `external_abort` / `stream_aborted` / `stream_error` 중 하나.
    assert!(
        matches!(
            outcome.run_outcome.stop_reason,
            Stop::ExternalAbort | Stop::StreamAborted | Stop::StreamError { .. },
        ),
        "stop_reason 자리 hard variant. got: {:?}",
        outcome.run_outcome.stop_reason,
    );
}
