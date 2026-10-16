//! `KernelActor` 시작/종료 lifecycle 회귀 — ready signal barrier + channel close
//! 후 자연 종료.
//!
//! design ref: `docs/concept/02-architecture.md § kernel`.

use std::time::Duration;

use fug_kernel::{ActorHarness, EmptyLlm, KernelCommand, NoopHooks};
use fug_kernel::testing::llm_scripts::user_msg;
use fug_types::Stop;

#[tokio::test]
async fn actor_processes_commands_only_after_ready_signal() {
    // ready signal 전엔 actor 가 명령 처리 안 함 (signal 송신 후만 진입).
    let mut spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);

    // 명령 송신 (ready signal 송신 *전*).
    spawned
        .commands_tx
        .send(KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        })
        .await
        .expect("send must succeed");

    // outcome 도착 안 함 (actor 가 ready barrier 에서 await 중).
    let timed_out = tokio::time::timeout(Duration::from_millis(50), spawned.outcomes_rx.recv())
        .await
        .is_err();
    assert!(timed_out, "actor must not process commands before ready signal");

    // ready signal 송신 → actor 가 명령 처리 진입 → outcome 도착.
    spawned.ready_tx.send(()).expect("ready signal send");
    let outcome = tokio::time::timeout(Duration::from_secs(1), spawned.outcomes_rx.recv())
        .await
        .expect("outcome must arrive")
        .expect("outcome Some");
    // EmptyLlm + NoopHooks → B3 의 'stream ended without Done' StreamError.
    // 의미: ready signal 후 명령 처리됐다는 회귀 — stop_reason 종류는 무관.
    assert!(matches!(
        outcome.stop_reason,
        Stop::StreamError { .. } | Stop::NoToolCalls
    ));

    drop(spawned.commands_tx);
    let _ = spawned.join.await;
}

#[tokio::test]
async fn actor_terminates_when_ready_signal_sender_drops_without_send() {
    // ready barrier: ReadyHandle drop (signal 미송신) → ready_signal_rx 가
    // RecvError → actor return. signal err path 회귀.
    let spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);

    // ready_tx drop (send 없이) — driver 가 ReadyHandle 폐기 시뮬.
    drop(spawned.ready_tx);

    // actor 자연 종료.
    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(
        joined.is_ok(),
        "actor must terminate when ready_signal sender drops without send"
    );
}

#[tokio::test]
async fn actor_terminates_when_commands_channel_closes() {
    // commands_tx drop (driver 측 ActiveHandle drop) → recv None → actor 자연 종료.
    let spawned = ActorHarness::spawn(NoopHooks, EmptyLlm);
    spawned.ready_tx.send(()).expect("ready signal");

    // 명령 없이 commands_tx drop.
    drop(spawned.commands_tx);

    // actor 가 자연 종료해야 함 — JoinHandle 가 timeout 안에 완료.
    let joined = tokio::time::timeout(Duration::from_secs(1), spawned.join).await;
    assert!(joined.is_ok(), "actor must terminate when commands channel closes");
    let _ = spawned.cancel;
}
