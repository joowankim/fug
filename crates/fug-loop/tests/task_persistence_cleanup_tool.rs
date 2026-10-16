//! θ-2a (FUG-34) — `cancel_safety::RequiresCleanup` 도구 + persistence 통합
//! 회귀 (Q9).
//!
//! T-9 (task 의 cancel_safety 허용 정책) + drain-before-outcome (heavy cleanup
//! 강제) 의 *통합 회귀*. RequiresCleanup 도구가 *등록 + 실행* + 결과
//! 영속화 정상 동작.
//!
//! 본 테스트는 happy path 시나리오 — RequiresCleanup 도구가 실 cleanup 없이
//! 정상 완료 → ToolResult commit → 다음 turn → 최종 outcome → jsonl 에
//! 4 메시지 (user + assistant turn 1 (tool_call) + tool_result + assistant turn 2
//! (final text)) 모두 보유.
//!
//! kernel-level cleanup grace (cancel 시 도구의 협력적 cleanup 보장) 자체는
//! kernel 책임 — `ζ-5` tests/cancel_safety/* 가 검증. 본 통합 테스트는 *task-loop
//! 의 persistence wiring* 이 RequiresCleanup 도구를 차별 없이 다룬다는 점 확인.

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_loop::task::testing::{drain_events_and_outcome, tool_call_then_reply, MockClock, MockTool};
use fug_loop::task::{IdleTask, TaskToolRegistry};
use fug_types::{AgentMessage, CancelSafety, Committed, NoCustom, SessionId, ToolError};
use serde_json::Value;
use tempfile::TempDir;

#[tokio::test]
async fn requires_cleanup_tool_run_persists_tool_result_in_jsonl() {
    // arrange — `echo` 이름의 RequiresCleanup 도구 + jsonl persister.
    // tool_call_then_reply 의 turn 1 은 `{"k":"v"}` 인자로 `echo` 호출 → 본 도구
    // 가 *그 인자 그대로 echo back*. RequiresCleanup 마킹이 task 정책상 허용 (T-9).
    let cleanup_echo: MockTool<Value, Value> =
        MockTool::new("echo", |args: Value| async move { Ok::<Value, ToolError>(args) })
            .with_cancel_safety(CancelSafety::RequiresCleanup);

    let mut tools = TaskToolRegistry::new();
    tools
        .register(cleanup_echo)
        .expect("task: RequiresCleanup 도구 등록 성공 (T-9)");

    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("cleanup_tool".into());
    let persister = JsonlPersister::new(tmpdir.path());

    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(tool_call_then_reply())
        .clock(MockClock)
        .tools(tools)
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;

    // act — happy path 실행 (abort 없음).
    let active = idle.start_with_text("call echo").await;
    let (outcome, idle) = drain_events_and_outcome(active).await;
    idle.shutdown().await;

    // assert (1) — turn 2 final text 가 추출됨 (정상 완료).
    assert!(
        outcome.extracted.is_some(),
        "정상 완료 → extracted = Some. got: {:?}",
        outcome.extracted,
    );

    // assert (2) — jsonl 에 4 메시지 모두 보유.
    // (user → assistant turn 1 (tool_call only) → tool_result → assistant turn 2)
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    assert_eq!(
        4,
        loaded.len(),
        "user + assistant(tool_call) + tool_result + assistant(text) = 4 메시지. \
         loaded: {loaded:?}",
    );

    // 순서 검증
    assert!(matches!(loaded[0].get(), AgentMessage::User(text) if text == "call echo"));
    assert!(matches!(loaded[1].get(), AgentMessage::Assistant(_)));
    assert!(matches!(loaded[2].get(), AgentMessage::ToolResult(_)));
    assert!(matches!(loaded[3].get(), AgentMessage::Assistant(_)));
}
