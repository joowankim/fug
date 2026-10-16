//! 1 turn user → assistant text → outcome 의 e2e 흐름 회귀.
//!
//! Mock LLM 단일 텍스트 응답 → kernel actor 가 NoToolCalls 로 종료 (soft stop).
//! routing 이 task broadcast 로 1:1 미러 forward + outcome 수신 시 *Extractor 적용*
//! 하여 TaskOutcome.extracted 채움 — T-5 의 e2e 검증.

use std::time::Duration;

use futures::StreamExt;

use fug_loop::task::testing::{MockClock, single_reply};
use fug_loop::task::{IdleTask, TaskEvent};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn one_turn_emits_lifecycle_events_and_extracted_text() {
    // arrange — Mock LLM 단일 텍스트 응답 "result: 42".
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(single_reply("result: 42"))
        .clock(MockClock)
        .build()
        .await;

    // act — start_with_text → events 수집 spawn → outcome 대기.
    let active = idle.start_with_text("compute X").await;
    let events_handle = {
        let stream = active.events();
        tokio::spawn(async move {
            futures::pin_mut!(stream);
            let mut collected = Vec::new();
            while let Some(ev) = stream.next().await {
                collected.push(ev);
            }
            collected
        })
    };
    let (outcome, _idle) = active.outcome().await;
    let events = tokio::time::timeout(Duration::from_secs(2), events_handle)
        .await
        .expect("events stream completes within timeout")
        .expect("events task joined");

    // assert — outcome: tool call 없으니 NoToolCalls (soft stop).
    assert!(
        matches!(outcome.run_outcome.stop_reason, Stop::NoToolCalls),
        "happy path → no tool call → Stop::NoToolCalls. got: {:?}",
        outcome.run_outcome.stop_reason,
    );
    // assert — Extractor (default LastAssistantTextExtractor) 가 마지막 assistant
    // text 추출. T-5 의 핵심 회귀.
    assert_eq!(
        Some("result: 42".to_string()),
        outcome.extracted,
        "extracted 가 마지막 assistant text 와 일치. got: {:?}",
        outcome.extracted,
    );
    // assert — stream lifecycle: AgentStart 로 시작, AgentEnd 로 종료.
    assert!(
        matches!(events.first(), Some(TaskEvent::AgentStart)),
        "stream 첫 이벤트가 AgentStart. got: {:?}",
        events.first(),
    );
    assert_eq!(
        Some(&TaskEvent::AgentEnd),
        events.last(),
        "stream 마지막 이벤트가 AgentEnd. got: {:?}",
        events.last(),
    );
    // assert — turn lifecycle 의 TurnStart 포함.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TaskEvent::TurnStart { .. })),
        "TurnStart 포함",
    );
}
