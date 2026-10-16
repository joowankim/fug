//! 1 turn user → assistant (no tool call) → outcome 의 e2e 흐름 회귀.
//!
//! Mock LLM 단일 텍스트 응답 → kernel actor 가 NoToolCalls 로 종료 (soft stop).
//! routing 이 chat broadcast 로 1:1 미러 forward — primary_receiver 패턴이
//! race-free 보장 (idle.start 가 commands.send 전 subscribe).

use std::time::Duration;

use futures::StreamExt;

use fug_loop::chat::testing::{MockClock, single_reply};
use fug_loop::chat::{ChatEvent, IdleChat};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn one_turn_emits_lifecycle_events_and_no_tool_calls_outcome() {
    // arrange — Mock LLM 단일 텍스트 응답.
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(single_reply("hello!"))
        .clock(MockClock)
        .build()
        .await;

    // act — start_with_text → events 수집 spawn → outcome 대기.
    let active = idle.start_with_text("hi").await;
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
        matches!(outcome.stop_reason, Stop::NoToolCalls),
        "happy path → no tool call → Stop::NoToolCalls. got: {:?}",
        outcome.stop_reason,
    );
    // assert — stream lifecycle: AgentStart 로 시작, AgentEnd 로 종료.
    assert!(
        matches!(events.first(), Some(ChatEvent::AgentStart)),
        "stream 첫 이벤트가 AgentStart. got: {:?}",
        events.first(),
    );
    assert_eq!(
        Some(&ChatEvent::RunEnded {
            stop: Stop::NoToolCalls
        }),
        events.last(),
        "FUG-91 — stream 마지막 이벤트가 RunEnded (AgentEnd 후 자리 routing 자리 \
         broadcast_run_ended 자리 yield). got: {:?}",
        events.last(),
    );
    // assert — turn lifecycle 의 TurnStart 포함. TurnEnd 는 *NoToolCalls 시점에
    // 발화 안 됨* (B4 가 turn 종료 *전* 에 stop 결정) — 검증 대상 아님.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ChatEvent::TurnStart { .. })),
        "TurnStart 포함",
    );
    // FUG-80 — happy turn 자리 MessageEnd 가 정확히 2건 발화 (1 User + 1 Assistant).
    // chat routing 의 commits arm 이 user/assistant 각 commit 자리 derive → broadcast.
    // chat-cli 의 `apply` 가 본 이벤트로 history 누적 — *streaming partial 사라진 자리
    // 회복*. FUG-79 머지 후 Gemini 단일 chunk streaming 자리 발견 (FUG-80) 의 회귀 보호.
    let message_ends: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ChatEvent::MessageEnd { .. }))
        .collect();
    assert_eq!(
        2,
        message_ends.len(),
        "happy turn: user commit 1 + assistant commit 1 = 2 MessageEnd. got: {message_ends:?}",
    );
}
