//! `skill_tool_subset_integration` (FUG-63) — skill turn 의 *허용 tool subset*
//! 강제 흐름을 외부 사용자 관점에서 회귀.
//!
//! 검증 자리:
//! - `skill_with_tools_subset_blocks_unlisted_call` — `tools: [read]` skill +
//!   bash 호출 → `BlockReason::PolicyViolation`
//! - `skill_without_tools_field_allows_all_tools` — `tools:` 키 부재 skill →
//!   모든 tool 통과 (deactivate)
//! - `plain_user_input_after_skill_turn_restores_all_tools` — skill turn 종료 →
//!   다음 plain input 진입 → deactivate → 모든 tool 통과
//! - `skill_tools_unlisted_in_registry_falls_through_to_registry_error` —
//!   skill `tools: [foobar]` (registry 미등록 name) → SkillPolicyBehavior set
//!   통과 → registry 미스 자연 차단 (M16 silent mode 회귀)
//!
//! 흐름 = `dispatch_skill_compose` → `SkillPolicyHandle::activate / deactivate`
//! → `AppBehavior::before_tool` (skill_policy → permission 순서) 합성 회귀.
//! RunLoop 진입 부담 (TUI / LlmClient) 회피 — 합성 invariant 만.

use std::collections::HashSet;

use fug_kernel::{HookCtx, ToolCallView};
use fug_loop::chat::{ChatBehavior, QuitBehavior};
use fug_types::{BlockReason, NoCustom, SessionId};
use tokio_util::sync::CancellationToken;

use fug::app::chat::behavior::AppBehavior;
use fug::app::chat::skill_output_limits::SkillOutputLimitsBehavior;
use fug::app::chat::skill_policy::{SkillPolicyBehavior, SkillPolicyHandle};
use fug::permission::{
    PermissionPolicy, PermissionPromptBehavior, PromptChannel, SkillPermissionHandle,
};
use fug::skill::{DispatchOutcome, Skill, SkillIndex, SkillSource, dispatch_skill_compose};

/// auto-allow PermissionPromptBehavior — skill_policy 분기 회귀에 prompt UX 부담
/// 회피.
fn auto_allow_permission() -> PermissionPromptBehavior {
    // FUG-67 — skill_perms 자리는 비활성 None — skill_policy 합성 회귀 자체에
    // permission 측 skill 분기 진입 부재.
    let (skill_perms_state, _handle) = SkillPermissionHandle::new();
    PermissionPromptBehavior::new(
        PromptChannel::new(),
        PermissionPolicy::allow_all(),
        skill_perms_state,
    )
}

/// `(AppBehavior, SkillPolicyHandle)` 생성 helper — 5 sub-behavior 합성 (FUG-64
/// 진입 후) skill handle 만 caller 에 반환.
fn build_behavior() -> (AppBehavior, SkillPolicyHandle) {
    let (quit, _quit_handle) = QuitBehavior::new();
    let (skill_policy, skill_handle) = SkillPolicyBehavior::new();
    let (skill_output_limits, _output_limits_handle) =
        SkillOutputLimitsBehavior::new(&SessionId("test_skill_tool_subset".into()));
    let behavior = AppBehavior::new(
        quit,
        skill_policy,
        auto_allow_permission(),
        None,
        skill_output_limits,
    );
    (behavior, skill_handle)
}

/// `SkillIndex` 에 1 skill (`name=foo`, `tools=<arg>`) 등록.
fn index_with_skill(tools: Option<Vec<String>>) -> SkillIndex {
    let mut index = SkillIndex::default();
    index.entries.insert(
        "foo".to_string(),
        Skill {
            name: "foo".to_string(),
            description: None,
            body: "skill body".to_string(),
            source: SkillSource::Project,
            tools,
            permissions: None,
            output_limits: None,
        },
    );
    index
}

#[tokio::test]
async fn skill_with_tools_subset_blocks_unlisted_call() {
    // arrange — `tools: [read]` skill + bash 호출.
    let index = index_with_skill(Some(vec!["read".to_string()]));
    let (behavior, handle) = build_behavior();
    let DispatchOutcome::Compose { tools, .. } =
        dispatch_skill_compose("foo", None, &index)
    else {
        panic!("expected Compose outcome");
    };
    // RunLoop 의 activate / deactivate 분기 시뮬레이션.
    match tools {
        Some(allowed) => handle.activate(allowed.into_iter().collect()).await,
        None => handle.deactivate().await,
    }

    // act — bash 호출 (subset 미등록).
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", "{}");
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &call, &ctx)
        .await;

    // assert — skill_policy 가 먼저 차단 (permission prompt 거치지 않음).
    assert_eq!(Some(BlockReason::PolicyViolation), decision);
}

#[tokio::test]
async fn skill_without_tools_field_allows_all_tools() {
    // arrange — tools 키 부재 skill (M5 — 모든 tool 허용).
    let index = index_with_skill(None);
    let (behavior, handle) = build_behavior();
    let DispatchOutcome::Compose { tools, .. } =
        dispatch_skill_compose("foo", None, &index)
    else {
        panic!("expected Compose outcome");
    };
    match tools {
        Some(allowed) => handle.activate(allowed.into_iter().collect()).await,
        None => handle.deactivate().await,
    }

    // act — bash 호출.
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", "{}");
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &call, &ctx)
        .await;

    // assert — skill_policy deactivate → permission auto_allow → None 통과.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn plain_user_input_after_skill_turn_restores_all_tools() {
    // arrange — `tools: [read]` skill 활성 후 plain input 진입.
    let index = index_with_skill(Some(vec!["read".to_string()]));
    let (behavior, handle) = build_behavior();
    let DispatchOutcome::Compose { tools: skill_tools, .. } =
        dispatch_skill_compose("foo", None, &index)
    else {
        panic!("expected Compose outcome");
    };
    // 1) skill 진입 — activate.
    handle
        .activate(skill_tools.unwrap().into_iter().collect::<HashSet<String>>())
        .await;
    // 2) plain user input 진입 — deactivate (RunLoop 의 StartTurn 자리).
    handle.deactivate().await;

    // act — bash 호출 (subset 활성 시 차단되지만 deactivate 후라 허용).
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", "{}");
    let decision = <AppBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &call, &ctx)
        .await;

    // assert — deactivate 후 모든 tool 허용 복원.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn skill_tools_unlisted_in_registry_falls_through_to_registry_error() {
    // arrange — `tools: [foobar]` (registry 미등록 name) — M16 silent mode 회귀.
    let index = index_with_skill(Some(vec!["foobar".to_string()]));
    let (behavior, handle) = build_behavior();
    let DispatchOutcome::Compose { tools, .. } =
        dispatch_skill_compose("foo", None, &index)
    else {
        panic!("expected Compose outcome");
    };
    handle
        .activate(tools.unwrap().into_iter().collect::<HashSet<String>>())
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);

    // act 1 — `foobar` 호출 (set 멤버 — SkillPolicyBehavior 통과).
    let foobar_call = ToolCallView::new("foobar", "{}");
    let foobar_decision =
        <AppBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &foobar_call, &ctx).await;

    // act 2 — `read` 호출 (set 미등록 — SkillPolicyBehavior 차단).
    let read_call = ToolCallView::new("read", "{}");
    let read_decision =
        <AppBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &read_call, &ctx).await;

    // assert — SkillPolicyBehavior 는 set membership 만 본다.
    // `foobar` = set 멤버 → 통과 (registry 미스는 *그 다음 kernel 단계* 책임, M16 silent mode).
    assert_eq!(None, foobar_decision);
    // `read` = set 외 → PolicyViolation.
    assert_eq!(Some(BlockReason::PolicyViolation), read_decision);
}
