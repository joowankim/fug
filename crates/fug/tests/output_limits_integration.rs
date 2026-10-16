//! `output_limits_integration` (FUG-64) — skill turn 의 *tool 결과 size cap +
//! spill to file* 흐름을 외부 사용자 관점에서 회귀.
//!
//! 검증 자리:
//! - `skill_output_limits_active_during_skill_turn_caps_tool_output` — skill
//!   진입 + 큰 result → override + spill 파일 존재 (builtin tool name)
//! - `skill_output_limits_inactive_after_skill_turn_passes_through` — skill
//!   turn 종료 후 plain input 진입 → cap 미적용
//! - `mcp_tool_output_capped_by_skill_output_limits` — MCP tool name 키
//!   (`read_file`) + 큰 응답 → spill 진입 (M6 정합)
//! - `cleanup_session_dir_removes_spill_files_after_session_end` —
//!   `RunLoop::shutdown` 의 cleanup 자리 시뮬레이션 (실 RunLoop TUI 진입 부담 회피)
//! - `spill_write_does_not_go_through_permission_before_tool_hook` — spill 자리
//!   가 `[permission.write].scope` 분기 거치지 않음 (M5 — internal write 정합 검증)
//!
//! 흐름 = `dispatch_skill_compose` → `SkillOutputLimitsHandle::activate` →
//! `AppBehavior::after_tool` (skill_output_limits delegation) → spill writer +
//! override. RunLoop TUI 부담 회피 — 합성 invariant 만.

use std::collections::HashMap;

use fug_kernel::{HookCtx, ToolCallView};
use fug_loop::chat::{ChatBehavior, QuitBehavior};
use fug_types::{NoCustom, SessionId, ToolCallId, ToolResult};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use fug::app::chat::behavior::AppBehavior;
use fug::app::chat::skill_output_limits::{
    OutputLimits, SkillOutputLimitsBehavior, SkillOutputLimitsHandle, cleanup_session_dir,
    spill_write,
};
use fug::app::chat::skill_policy::SkillPolicyBehavior;
use fug::permission::{
    PermissionPolicy, PermissionPromptBehavior, PromptChannel, SkillPermissionHandle,
};
use fug::skill::{
    DispatchOutcome, Skill, SkillIndex, SkillSource, dispatch_skill_compose,
};

/// auto-allow PermissionPromptBehavior — output_limits 분기 회귀에 prompt UX 부담
/// 회피.
fn auto_allow_permission() -> PermissionPromptBehavior {
    let (skill_perms_state, _handle) = SkillPermissionHandle::new();
    PermissionPromptBehavior::new(
        PromptChannel::new(),
        PermissionPolicy::allow_all(),
        skill_perms_state,
    )
}

/// `(AppBehavior, SkillOutputLimitsHandle, session_dir)` 생성 — behavior 가 명시
/// session_dir 보유하도록 *내부 자리 우회* — 통합 test 격리.
///
/// `SkillOutputLimitsBehavior::new` 는 `$TMPDIR` 의 실제 자리를 사용하므로 test
/// 격리를 위해 *test 별 `SessionId`* 사용 (`session_dir` = `$TMPDIR/fug-{id}/`).
/// caller 가 cleanup 자리에서 자기 자리 청소.
fn build_behavior_with_session(
    session_id: &SessionId,
) -> (AppBehavior, SkillOutputLimitsHandle) {
    let (quit, _quit_handle) = QuitBehavior::new();
    let (skill_policy, _skill_handle) = SkillPolicyBehavior::new();
    let (skill_output_limits, output_limits_handle) =
        SkillOutputLimitsBehavior::new(session_id);
    let behavior = AppBehavior::new(
        quit,
        skill_policy,
        auto_allow_permission(),
        None,
        skill_output_limits,
    );
    (behavior, output_limits_handle)
}

/// `SkillIndex` 에 1 skill 등록 — `output_limits` 자리만 주입.
fn index_with_output_limits(output_limits: Option<OutputLimits>) -> SkillIndex {
    let mut index = SkillIndex::default();
    index.entries.insert(
        "foo".to_string(),
        Skill {
            name: "foo".to_string(),
            description: None,
            body: "skill body".to_string(),
            source: SkillSource::Project,
            tools: None,
            permissions: None,
            output_limits,
        },
    );
    index
}

/// `dispatch_skill_compose` 의 `output_limits` 만 추출 — RunLoop 진입 부담 회피
/// helper.
fn extract_output_limits(index: &SkillIndex) -> Option<OutputLimits> {
    let DispatchOutcome::Compose { output_limits, .. } = dispatch_skill_compose("foo", None, index)
    else {
        panic!("expected Compose outcome");
    };
    output_limits
}

/// session dir cleanup — test 종료 자리 강제. 본 test 가 직접 `cleanup_session_dir`
/// 를 호출해 RunLoop::shutdown 자리의 정합 검증 + tempdir 흔적 정리.
fn cleanup_session(session_id: &SessionId) {
    let dir = std::env::temp_dir().join(format!("fug-{}", session_id.0));
    let _ = cleanup_session_dir(&dir);
}

#[tokio::test]
async fn skill_output_limits_active_during_skill_turn_caps_tool_output() {
    // arrange — `output_limits: bash=100B` skill + bash result 1KB.
    let session_id = SessionId("fug64_integ_active".to_string());
    cleanup_session(&session_id);
    let mut per_tool = HashMap::new();
    per_tool.insert("bash".to_string(), 100);
    let limits = OutputLimits::new(None, per_tool);
    let index = index_with_output_limits(Some(limits));
    let (behavior, handle) = build_behavior_with_session(&session_id);

    // 1) skill 진입 — extract + activate (RunLoop 의 apply_skill_output_limits_decision 자리).
    let limits = extract_output_limits(&index).expect("skill has output_limits");
    handle.activate(limits).await;

    // act — 큰 bash result.
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let large = "x".repeat(1024);
    let result = ToolResult {
        call_id: ToolCallId("c_bash".into()),
        details: Value::String(large.clone()),
        is_error: false,
    };
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::after_tool(
        &behavior, "bash", &result, &ctx,
    )
    .await;

    // assert — override 발사 + spill 파일 존재 + 파일 내용 = 전체 serialized.
    let over = decision.expect("override expected");
    assert!(!over.is_error);
    let spill_path = std::env::temp_dir()
        .join(format!("fug-{}", session_id.0))
        .join("bash-c_bash.log");
    assert!(spill_path.exists(), "spill file missing: {spill_path:?}");
    assert_eq!(result.details.to_string(), std::fs::read_to_string(&spill_path).unwrap());
    assert!(
        over.details.contains("bytes omitted"),
        "details marker missing: {}",
        over.details,
    );

    // cleanup
    cleanup_session(&session_id);
}

#[tokio::test]
async fn skill_output_limits_inactive_after_skill_turn_passes_through() {
    // arrange — skill turn (10B cap) → plain input 진입 (deactivate) → 큰 result.
    let session_id = SessionId("fug64_integ_deactivate".to_string());
    cleanup_session(&session_id);
    let (behavior, handle) = build_behavior_with_session(&session_id);

    // 1) skill 진입 — activate (10B cap).
    let limits = OutputLimits::new(Some(10), HashMap::new());
    handle.activate(limits).await;
    // 2) plain input 진입 (StartTurn 자리) — deactivate.
    handle.deactivate().await;

    // act — 큰 bash result.
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let result = ToolResult {
        call_id: ToolCallId("c1".into()),
        details: Value::String("x".repeat(1024)),
        is_error: false,
    };
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::after_tool(
        &behavior, "bash", &result, &ctx,
    )
    .await;

    // assert — deactivate 후 모든 result passthrough.
    assert_eq!(None, decision);

    cleanup_session(&session_id);
}

#[tokio::test]
async fn mcp_tool_output_capped_by_skill_output_limits() {
    // arrange — `output_limits: read_file=50B` (MCP tool name 키, M6 정합) + 큰 응답.
    let session_id = SessionId("fug64_integ_mcp".to_string());
    cleanup_session(&session_id);
    let mut per_tool = HashMap::new();
    per_tool.insert("read_file".to_string(), 50);
    let limits = OutputLimits::new(None, per_tool);
    let index = index_with_output_limits(Some(limits));
    let (behavior, handle) = build_behavior_with_session(&session_id);

    let limits = extract_output_limits(&index).expect("skill has output_limits");
    handle.activate(limits).await;

    // act — MCP tool `read_file` 의 큰 응답.
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let result = ToolResult {
        call_id: ToolCallId("c_mcp".into()),
        details: Value::String("x".repeat(1024)),
        is_error: false,
    };
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::after_tool(
        &behavior, "read_file", &result, &ctx,
    )
    .await;

    // assert — MCP tool 도 cap 적용 + spill 진입 (builtin 동등 자리).
    assert!(decision.is_some(), "MCP tool override expected");
    let spill_path = std::env::temp_dir()
        .join(format!("fug-{}", session_id.0))
        .join("read_file-c_mcp.log");
    assert!(spill_path.exists(), "MCP spill file missing");

    cleanup_session(&session_id);
}

#[tokio::test]
async fn cleanup_session_dir_removes_spill_files_after_session_end() {
    // arrange — spill 파일 1개 생성 + RunLoop::shutdown 시뮬레이션.
    let session_id = SessionId("fug64_integ_cleanup".to_string());
    cleanup_session(&session_id);
    let dir = std::env::temp_dir().join(format!("fug-{}", session_id.0));
    spill_write(&dir, "bash", "c1", "content").expect("spill write");
    assert!(dir.exists());
    assert!(dir.join("bash-c1.log").exists());

    // act — RunLoop::shutdown 의 cleanup_session_dir 호출 자리.
    cleanup_session_dir(&dir).expect("cleanup ok");

    // assert — 디렉토리 삭제.
    assert!(!dir.exists(), "session dir should be removed");
}

#[tokio::test]
async fn spill_write_does_not_go_through_permission_before_tool_hook() {
    // M5 정합 — spill 은 *behavior 측 직접 fs write* 라 before_tool 거치지 않음.
    // 즉 `[permission.write].scope` 가 spill 자리에 영향 0. 본 test 는 *명시 검증*
    // — before_tool 의 결정이 *spill 결과* 와 무관함을 확인.
    let session_id = SessionId("fug64_integ_permission".to_string());
    cleanup_session(&session_id);
    let (behavior, handle) = build_behavior_with_session(&session_id);
    let limits = OutputLimits::new(Some(50), HashMap::new());
    handle.activate(limits).await;

    // arrange — before_tool 가 write tool 에 대해 어떤 결정을 내리는지 사전 capture.
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let write_call = ToolCallView::new("write", r#"{"path":"/tmp/random","content":"x"}"#);
    let before_decision = <AppBehavior as ChatBehavior<NoCustom>>::before_tool(
        &behavior,
        &write_call,
        &ctx,
    )
    .await;

    // act — 임의의 tool 결과 spill (after_tool 진입).
    let result = ToolResult {
        call_id: ToolCallId("c_perm".into()),
        details: Value::String("y".repeat(1024)),
        is_error: false,
    };
    let after_decision = <AppBehavior as ChatBehavior<NoCustom>>::after_tool(
        &behavior, "bash", &result, &ctx,
    )
    .await;

    // assert — spill 진입 + spill 파일 존재 (before_tool 의 결정과 무관 자리).
    assert!(after_decision.is_some(), "after_tool override expected");
    let spill_path = std::env::temp_dir()
        .join(format!("fug-{}", session_id.0))
        .join("bash-c_perm.log");
    assert!(spill_path.exists(), "spill file missing — internal write 자리");
    // before_tool 결과는 본 test 의 의도 (auto_allow → None)와 일치 — spill 자리와
    // 무관 자리 명시 확인.
    assert_eq!(None, before_decision);

    cleanup_session(&session_id);
}
