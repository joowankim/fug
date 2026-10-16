//! Tool round-trip e2e — turn 1 toolCall (LLM 이 `echo` 호출) → kernel actor 가
//! `EchoTool` 실행 → turn 2 final text → outcome NoToolCalls.
//!
//! events stream 에 `ToolStart` / `ToolEnd` 도착 + TaskToolRegistry 의 도구가 실제
//! 실행됨 확인 (tool round-trip 의 e2e). turn 2 final text 가 extractor 로 추출됨.

use std::time::Duration;

use futures::StreamExt;

use fug_loop::task::testing::{EchoTool, MockClock, tool_call_then_reply};
use fug_loop::task::{IdleTask, TaskEvent, TaskToolRegistry};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn tool_call_round_trip_emits_tool_events_and_extracted_final_text() {
    // arrange — EchoTool 등록 + 2-turn LLM (turn 1: toolCall, turn 2: noToolCall text).
    let mut tools = TaskToolRegistry::new();
    tools.register(EchoTool).expect("echo register succeeds");
    let idle: IdleTask<NoCustom> = IdleTask::builder()
        .llm(tool_call_then_reply())
        .clock(MockClock)
        .tools(tools)
        .build()
        .await;

    // act — events 수집 spawn + outcome 대기.
    let active = idle.start_with_text("call echo").await;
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

    // assert — turn 2 final text 후 NoToolCalls 종료.
    assert!(
        matches!(outcome.run_outcome.stop_reason, Stop::NoToolCalls),
        "tool_use → turn 2 reply has no tool call → NoToolCalls. got: {:?}",
        outcome.run_outcome.stop_reason,
    );
    // assert — extractor 가 turn 2 의 final assistant text 추출 (turn 1 의 tool_use
    // only 메시지는 text 비어 None 분기 → 직전 assistant 로 거슬러 안 가지만 turn 2
    // 가 *마지막* 이라 그 text 가 결과).
    assert!(
        outcome.extracted.is_some(),
        "turn 2 final text 존재 → extracted Some. got: {:?}",
        outcome.extracted,
    );
    // assert — events 에 ToolStart("echo") + ToolEnd(is_error=false) 포함.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TaskEvent::ToolStart { name, .. } if name == "echo")),
        "ToolStart(echo) 포함. events: {:?}",
        events,
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TaskEvent::ToolEnd { outcome, .. } if !outcome.is_err())),
        "ToolEnd(outcome=Ok) 포함. events: {:?}",
        events,
    );
    // assert — stream 의 마지막은 AgentEnd.
    assert_eq!(Some(&TaskEvent::AgentEnd), events.last());
}
