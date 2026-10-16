//! `KernelActor` idle dispatch 회귀 — Steer / FollowUp / UpdateConfig / Shutdown
//! 의 *idle 시점* 처리 + Start arm.
//!
//! design ref: `docs/concept/02-architecture.md § kernel`.

use std::time::Duration;

use fug_kernel::testing::llm_scripts::{no_tool_call_script, user_msg};
use fug_kernel::{
    ActorHarness, AllowHooks, ConfigPatch, EmptyLlm, KernelCommand, MockLlm, MultiTurnMockLlm,
    NoopHooks, ShutdownKind, ToolExecutionMode, ToolRegistry,
};
use fug_types::{AgentMessage, Committed, NoCustom, Stop};
use tokio::sync::oneshot;

#[tokio::test]
async fn actor_idle_start_yields_outcome() {
    // 정상 case: Start → run_a_pipeline → outcome 송신.
    let mut spawned = ActorHarness::spawn(AllowHooks, MockLlm::scripted(no_tool_call_script()));
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send Start");

    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_steer_pushes_to_steering_queue_drained_by_b9_next_turn() {
    // idle Steer (Start 전) → state.steering_queue. 첫 turn 의 B9 가 drain →
    // pending. 두 번째 turn 의 B1 가 commit. commits 에 Steer 메시지 등장.
    let llm = MultiTurnMockLlm::new(vec![
        fug_kernel::testing::llm_scripts::tool_call_script(),
        no_tool_call_script(),
    ]);
    let mut spawned = ActorHarness::spawn_with_tools(AllowHooks, llm, {
        let mut tools = ToolRegistry::new();
        tools.register(fug_kernel::EchoTool);
        tools
    });
    spawned.ready_tx.send(()).expect("ready signal");

    // idle 상태에서 Steer.
    spawned
        .commands_tx
        .send(KernelCommand::Steer {
            message: user_msg("steer-idle"),
        })
        .await
        .expect("send Steer");

    // Start 송신.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start");

    // outcome 수신.
    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    // commits 에 "steer-idle" user 메시지 등장 — B9 drain → 다음 turn B1 commit.
    let mut commits: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();
    while let Ok(c) = spawned.commits_rx.try_recv() {
        commits.push(c);
    }
    let steer_committed = commits.iter().any(|c| {
        matches!(c.get(), AgentMessage::User(text) if text == "steer-idle")
    });
    assert!(
        steer_committed,
        "idle Steer must be drained by B9 and committed in next turn's B1. commits: {:?}",
        commits.iter().map(|c| c.get()).collect::<Vec<_>>()
    );

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_follow_up_pushes_to_follow_up_queue_drained_by_a3() {
    // idle FollowUp → state.follow_up_queue. 간접 검증: 첫 turn Soft Stop 후 A3
    // 가 follow_up_queue 1 메시지 drain → 두 번째 turn 진입.
    let llm = MultiTurnMockLlm::new(vec![no_tool_call_script(), no_tool_call_script()]);
    let mut spawned = ActorHarness::spawn(AllowHooks, llm);
    spawned.ready_tx.send(()).expect("ready signal");

    // idle FollowUp 송신.
    spawned
        .commands_tx
        .send(KernelCommand::FollowUp {
            message: user_msg("follow-up"),
        })
        .await
        .expect("send FollowUp");

    // Start.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start");

    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    // 첫 turn NoToolCalls (Soft) → A3 가 follow_up_queue drain → 두 번째 turn
    // 진입. 두 번째 turn 도 NoToolCalls → A3 가 empty queue → A4. final_messages
    // 에 "follow-up" user 메시지 포함.
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    let has_follow_up = outcome
        .final_messages
        .iter()
        .any(|c| matches!(c.get(), AgentMessage::User(t) if t == "follow-up"));
    assert!(
        has_follow_up,
        "idle FollowUp must be drained by A3 into next turn's pending. transcript: {:?}",
        outcome.final_messages.iter().map(|c| c.get()).collect::<Vec<_>>()
    );

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_update_config_applies_to_next_run() {
    // UpdateConfig 가 panic / error 없이 처리 + 다음 run 정상 진행.
    let mut spawned = ActorHarness::spawn(AllowHooks, MockLlm::scripted(no_tool_call_script()));
    spawned.ready_tx.send(()).expect("ready signal");

    let mut patch = ConfigPatch::default();
    patch.hook_deadline = Some(Duration::from_secs(1));
    spawned
        .commands_tx
        .send(KernelCommand::UpdateConfig(patch))
        .await
        .expect("send UpdateConfig");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send Start");

    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_update_config_applies_all_patch_fields() {
    // apply_patch 의 *모든* 4 필드 if-let-Some branch exercise. config 외부 read
    // 불가하므로 *간접 비파괴* — UpdateConfig 후 Start 가 정상 outcome 반환.
    let mut spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);
    spawned.ready_tx.send(()).expect("ready signal");

    // hook_deadline 은 일부러 None 으로 둠 — `apply_patch` 의 *None 분기* 회귀.
    // 다른 test (`actor_idle_update_config_applies_to_next_run`) 가 hook_deadline
    // Some 분기 회귀. 둘 합쳐 모든 if-let-Some 의 True/False 양쪽 branch cover.
    let mut patch = ConfigPatch::default();
    patch.llm_deadline = Some(Duration::from_secs(120));
    patch.cancel_grace_period = Some(Duration::from_secs(3));
    patch.tool_deadline = Some(Duration::from_secs(15));
    patch.tool_execution = Some(ToolExecutionMode::Parallel);

    spawned
        .commands_tx
        .send(KernelCommand::UpdateConfig(patch))
        .await
        .expect("send UpdateConfig");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: Vec::new(),
        })
        .await
        .expect("send Start");

    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(
        outcome.stop_reason,
        Stop::StreamError { .. } | Stop::NoToolCalls
    ));

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_shutdown_immediate_acks_cancels_and_terminates() {
    // idle Shutdown::Immediate → ack + cancel.cancel() + actor 종료.
    let spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);
    spawned.ready_tx.send(()).expect("ready signal");

    let (ack_tx, ack_rx) = oneshot::channel::<()>();
    spawned
        .commands_tx
        .send(KernelCommand::Shutdown {
            kind: ShutdownKind::Immediate,
            ack: ack_tx,
        })
        .await
        .expect("send Shutdown");

    let acked = tokio::time::timeout(Duration::from_millis(500), ack_rx).await;
    assert!(acked.is_ok(), "idle Shutdown::Immediate ack must arrive");
    assert!(
        spawned.cancel.is_cancelled(),
        "Immediate must trigger cancel"
    );

    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(
        joined.is_ok(),
        "actor must terminate after idle Shutdown::Immediate"
    );
}

#[tokio::test]
async fn actor_idle_shutdown_graceful_acks_without_cancel_and_terminates() {
    // idle Shutdown::Graceful → ack + cancel 미발동 + actor 종료. Immediate 와
    // 다른 점: cancel.cancel() *호출 안 함*.
    let spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);
    spawned.ready_tx.send(()).expect("ready signal");

    let (ack_tx, ack_rx) = oneshot::channel::<()>();
    spawned
        .commands_tx
        .send(KernelCommand::Shutdown {
            kind: ShutdownKind::Graceful,
            ack: ack_tx,
        })
        .await
        .expect("send Shutdown");

    let acked = tokio::time::timeout(Duration::from_millis(500), ack_rx).await;
    assert!(acked.is_ok(), "idle Shutdown::Graceful ack must arrive");
    assert!(
        !spawned.cancel.is_cancelled(),
        "Graceful must NOT trigger cancel"
    );

    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(
        joined.is_ok(),
        "actor must terminate after idle Shutdown::Graceful"
    );
}

#[tokio::test]
async fn actor_consecutive_starts_preserve_transcript_overwrites_pending() {
    // 디자인 결정 8.5 (ζ-5c): 2 회 연속 Start. 첫 run 의 transcript 가 *두 번째
    // run 의 시작 context* 로 자연 흐름. pending 만 overwrite.
    let llm = MultiTurnMockLlm::new(vec![no_tool_call_script(), no_tool_call_script()]);
    let mut spawned = ActorHarness::spawn(AllowHooks, llm);
    spawned.ready_tx.send(()).expect("ready signal");

    // 첫 Start.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start 1");

    let outcome1 = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome 1 timeout")
        .expect("outcome 1 Some");
    // 첫 outcome — transcript = [first user, asst1].
    assert!(matches!(outcome1.stop_reason, Stop::NoToolCalls));
    assert_eq!(2, outcome1.final_messages.len());

    // 두 번째 Start — 다른 prompts.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("second")],
        })
        .await
        .expect("send Start 2");

    let outcome2 = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome 2 timeout")
        .expect("outcome 2 Some");
    // 두 번째 outcome — transcript 가 *첫 run 보존* + 두 번째 run 의 [second, asst2]
    // 추가. 총 4 메시지.
    assert!(matches!(outcome2.stop_reason, Stop::NoToolCalls));
    assert_eq!(4, outcome2.final_messages.len());
    // 첫 번째 메시지가 여전히 "first" — transcript 보존 회귀.
    assert!(matches!(
        outcome2.final_messages[0].get(),
        AgentMessage::User(text) if text == "first"
    ));
    // 세 번째 메시지가 "second" — pending overwrite 후 B1 가 commit.
    assert!(matches!(
        outcome2.final_messages[2].get(),
        AgentMessage::User(text) if text == "second"
    ));

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}
