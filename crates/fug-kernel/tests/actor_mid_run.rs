//! `KernelActor` mid-run dispatch 회귀 — pipeline 진행 중 명령 (cancel /
//! Shutdown / Steer / FollowUp / Start) 처리.
//!
//! design ref: `docs/concept/02-architecture.md § kernel` + ζ-5d mailbox.

use std::time::Duration;

use fug_kernel::testing::llm_scripts::{no_tool_call_script, tool_call_script, user_msg};
use fug_kernel::{
    ActorHarness, AllowHooks, KernelCommand, MultiTurnMockLlm, ShutdownKind, ToolRegistry,
};
use fug_types::{AgentMessage, Committed, NoCustom, Stop};
use tokio::sync::oneshot;

mod common;
use common::{slow_no_tool_call_llm, MID_RUN_LLM_CHUNK_DELAY, MID_RUN_TRIGGER_DELAY};

#[tokio::test]
async fn actor_mid_run_cancel_yields_outcome_with_external_abort() {
    // mid-run cancel → run_a_pipeline 의 stage cancel polling 이 catch → ExternalAbort
    // outcome 송신.
    let mut spawned = ActorHarness::spawn(AllowHooks, slow_no_tool_call_llm());
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send Start");

    // 짧은 지연 후 cancel — pipeline 진행 중.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    spawned.cancel.cancel();

    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    // cancel 발동의 *증거* — ExternalAbort (stage polling 이 catch) 또는
    // StreamError (MockLlm 의 cancel-aware stream 이 early return → B3 의
    // "stream ended without Done" fallback). 둘 다 cancel propagation 정합.
    assert!(
        matches!(
            outcome.stop_reason,
            Stop::ExternalAbort | Stop::StreamError { .. }
        ),
        "expected cancel-related stop, got {:?}",
        outcome.stop_reason
    );

    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_mid_run_shutdown_immediate_acks_then_cancels_and_terminates() {
    // mid-run Shutdown::Immediate → ack 즉시 + cancel 발동 → pipeline 자연 종료 →
    // outcome ExternalAbort 송신 → actor 종료.
    let mut spawned = ActorHarness::spawn(AllowHooks, slow_no_tool_call_llm());
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send Start");

    // pipeline 진입 후 Shutdown::Immediate 송신.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    let (ack_tx, ack_rx) = oneshot::channel::<()>();
    spawned
        .commands_tx
        .send(KernelCommand::Shutdown {
            kind: ShutdownKind::Immediate,
            ack: ack_tx,
        })
        .await
        .expect("send Shutdown");

    // ack 즉시 도달 (pipeline 종료 전).
    let acked = tokio::time::timeout(Duration::from_millis(500), ack_rx).await;
    assert!(acked.is_ok(), "Shutdown ack must arrive quickly");

    // outcome 도 도달 — cancel-related stop (ExternalAbort 또는 StreamError).
    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(
        matches!(
            outcome.stop_reason,
            Stop::ExternalAbort | Stop::StreamError { .. }
        ),
        "expected cancel-related stop after Shutdown::Immediate, got {:?}",
        outcome.stop_reason
    );

    // actor 종료 — JoinHandle 가 완료.
    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(joined.is_ok(), "actor must terminate after Shutdown::Immediate");
}

#[tokio::test]
async fn actor_mid_run_steer_applies_to_next_turn() {
    // ζ-5d 의 진정한 mid-run mailbox 회귀 — mid-run Steer 가 mailbox 에 push 되어
    // 다음 turn 의 B9 가 drain → 그다음 turn 의 B1 commit 에 등장.
    //
    // 시나리오: 2-turn run (toolCall + noToolCall). turn 1 의 B5 진행 중 Steer →
    // turn 1 의 B9 가 mailbox drain → state.pending. turn 2 의 B1 가 pending 을
    // commit → commits 에 "steer-mid-run" 메시지 등장.
    let llm = MultiTurnMockLlm::new(vec![tool_call_script(), no_tool_call_script()])
        .with_delay(MID_RUN_LLM_CHUNK_DELAY);
    let mut spawned = ActorHarness::spawn_with_tools(AllowHooks, llm, {
        let mut tools = ToolRegistry::new();
        tools.register(fug_kernel::EchoTool);
        tools
    });
    spawned.ready_tx.send(()).expect("ready signal");

    // 첫 Start.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start");

    // mid-run Steer 송신 — turn 1 의 stream 진행 중 도착해 mailbox push.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    spawned
        .commands_tx
        .send(KernelCommand::Steer {
            message: user_msg("steer-mid-run"),
        })
        .await
        .expect("send Steer");

    // outcome 수신 (전체 2-turn run 종료).
    let outcome = tokio::time::timeout(Duration::from_secs(2), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    // commits 에 "steer-mid-run" 등장 — turn 1 B9 drain → turn 2 B1 commit.
    let mut commits: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();
    while let Ok(c) = spawned.commits_rx.try_recv() {
        commits.push(c);
    }
    let steer_committed = commits.iter().any(|c| {
        matches!(c.get(), AgentMessage::User(text) if text == "steer-mid-run")
    });
    assert!(
        steer_committed,
        "mid-run Steer must be drained by next turn's B9 and committed in turn after. commits: {:?}",
        commits.iter().map(|c| c.get()).collect::<Vec<_>>()
    );

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_mid_run_follow_up_applies_to_current_run_a3_reentry() {
    // ζ-5d: mid-run FollowUp → mailbox push → 현 run 의 Soft Stop (B4 NoToolCalls)
    // 후 A3 가 mailbox drain → state.pending → A2 재진입. outcome.final_messages
    // 에 FollowUp 메시지 등장.
    //
    // 시나리오: 2-turn run (둘 다 noToolCall — 첫 turn Soft Stop 후 A3 가
    // mid-run FollowUp 을 pending 으로 이동 → 두 번째 turn 의 B1 commit).
    let llm = MultiTurnMockLlm::new(vec![no_tool_call_script(), no_tool_call_script()])
        .with_delay(MID_RUN_LLM_CHUNK_DELAY);
    let mut spawned = ActorHarness::spawn(AllowHooks, llm);
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start");

    // mid-run FollowUp 송신 — turn 1 진행 중 mailbox push.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    spawned
        .commands_tx
        .send(KernelCommand::FollowUp {
            message: user_msg("follow-up-mid-run"),
        })
        .await
        .expect("send FollowUp");

    let outcome = tokio::time::timeout(Duration::from_secs(2), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    // 두 turn 모두 NoToolCalls (Soft) → A3 reentry 후 두 번째 turn 도 Soft → A4.
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    // outcome.final_messages 에 "follow-up-mid-run" 메시지 등장.
    let has_follow_up = outcome
        .final_messages
        .iter()
        .any(|c| matches!(c.get(), AgentMessage::User(t) if t == "follow-up-mid-run"));
    assert!(
        has_follow_up,
        "mid-run FollowUp must be drained by A3 reentry. transcript: {:?}",
        outcome.final_messages.iter().map(|c| c.get()).collect::<Vec<_>>()
    );

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_idle_steer_and_mid_run_steer_both_apply_in_order() {
    // ζ-5d: push 순서 보존 회귀 — idle Steer + mid-run Steer 가 *FIFO* 로
    // mailbox 에 누적. B9 가 drain 시 *순서 보존*.
    //
    // 시나리오: idle Steer "idle-1" → Start → mid-run Steer "mid-1" → outcome.
    // commits 의 *user message* 순서: prompts → idle-1 → mid-1 (B9 drain 순서).
    let llm = MultiTurnMockLlm::new(vec![tool_call_script(), no_tool_call_script()])
        .with_delay(MID_RUN_LLM_CHUNK_DELAY);
    let mut spawned = ActorHarness::spawn_with_tools(AllowHooks, llm, {
        let mut tools = ToolRegistry::new();
        tools.register(fug_kernel::EchoTool);
        tools
    });
    spawned.ready_tx.send(()).expect("ready signal");

    // idle Steer 먼저.
    spawned
        .commands_tx
        .send(KernelCommand::Steer {
            message: user_msg("idle-1"),
        })
        .await
        .expect("send idle Steer");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("start-prompt")],
        })
        .await
        .expect("send Start");

    // mid-run Steer.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    spawned
        .commands_tx
        .send(KernelCommand::Steer {
            message: user_msg("mid-1"),
        })
        .await
        .expect("send mid Steer");

    let outcome = tokio::time::timeout(Duration::from_secs(2), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));

    // final_messages 에서 user 메시지만 추출 — push 순서 보존 회귀.
    let user_texts: Vec<&str> = outcome
        .final_messages
        .iter()
        .filter_map(|c| match c.get() {
            AgentMessage::User(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    // 순서: start-prompt (Start arm), idle-1 (idle Steer → first turn B9 drain),
    // mid-1 (mid-run Steer → first turn B9 drain → second turn B1 commit).
    // idle-1 과 mid-1 *둘 다* 첫 turn 의 B9 가 한 번에 drain — push 순서 (idle-1
    // 먼저) 가 B1 commit 순서로 보존.
    let idle_pos = user_texts.iter().position(|&t| t == "idle-1");
    let mid_pos = user_texts.iter().position(|&t| t == "mid-1");
    assert!(
        idle_pos.is_some() && mid_pos.is_some(),
        "both Steer messages must appear in transcript. user_texts: {:?}",
        user_texts
    );
    assert!(
        idle_pos.unwrap() < mid_pos.unwrap(),
        "idle Steer (pushed first) must precede mid-run Steer in commit order. user_texts: {:?}",
        user_texts
    );

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_mid_run_start_during_in_flight_run_is_dropped() {
    // 디자인 결정 5 (ζ-5c): mid-run Start (in-flight run 중 Start 중복) → drop.
    // 첫 run outcome 1 회만 수신 (두 번째 Start 가 무시되므로 outcome 2 회 안 옴).
    let mut spawned = ActorHarness::spawn(AllowHooks, slow_no_tool_call_llm());
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("first")],
        })
        .await
        .expect("send Start 1");

    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    // 두 번째 Start — drop 됨.
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("second")],
        })
        .await
        .expect("send Start 2");

    // 첫 outcome 수신.
    let outcome1 = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome1 timeout")
        .expect("outcome1 Some");
    assert!(matches!(outcome1.stop_reason, Stop::NoToolCalls));

    // 두 번째 outcome 도착 안 함 — Start 2 가 drop 됐기 때문.
    let no_second =
        tokio::time::timeout(Duration::from_millis(200), spawned.outcomes_rx.recv())
            .await
            .is_err();
    assert!(no_second, "second Start mid-run must be dropped, no second outcome");

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_graceful_shutdown_waits_for_current_run_to_finish() {
    // 디자인 결정 10 (ζ-5c): Graceful = cancel 발동 안 함. 현 run 자연 종료 후
    // actor 종료. driver 는 ack (명령 수신 확인) + outcome (현 run 종료 확인) 모두
    // 수신.
    let mut spawned = ActorHarness::spawn(AllowHooks, slow_no_tool_call_llm());
    spawned.ready_tx.send(()).expect("ready signal");

    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send Start");

    // pipeline 진입 후 Graceful Shutdown.
    tokio::time::sleep(MID_RUN_TRIGGER_DELAY).await;
    let (ack_tx, ack_rx) = oneshot::channel::<()>();
    spawned
        .commands_tx
        .send(KernelCommand::Shutdown {
            kind: ShutdownKind::Graceful,
            ack: ack_tx,
        })
        .await
        .expect("send Shutdown");

    // ack 도달.
    let acked = tokio::time::timeout(Duration::from_millis(500), ack_rx).await;
    assert!(acked.is_ok(), "Graceful ack must arrive");

    // outcome 도 도달 — Graceful 은 cancel 발동 안 함 → pipeline 정상 종료 →
    // NoToolCalls (no_tool_call_script 진행 완료).
    let outcome = tokio::time::timeout(Duration::from_secs(2), spawned.outcomes_rx.recv())
        .await
        .expect("outcome timeout")
        .expect("outcome Some");
    assert!(
        matches!(outcome.stop_reason, Stop::NoToolCalls),
        "Graceful must let run finish naturally, got {:?}",
        outcome.stop_reason
    );

    // commands_tx drop → actor 자연 종료.
    drop(spawned.commands_tx);
    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(joined.is_ok(), "actor must terminate after commands close");
}
