use tokio_util::sync::CancellationToken;

use super::super::*;
use super::fixtures::*;

#[tokio::test]
async fn skill_permissions_deny_bash_returns_user_denied_without_prompt() {
    // arrange — skill_perms = {bash=Deny} + bash 호출. config 정책 부재.
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_default(), skill_perms.clone());
    handle_sharing(&skill_perms)
        .activate(skill_perms_with("bash", SkillPermissionRule::Deny))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"ls"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — skill 분기 Deny 즉시 차단.
    assert_eq!(Some(BlockReason::UserDenied), decision);
    assert!(channel.state.lock().await.pending.is_none());
}

#[tokio::test]
async fn skill_permissions_allow_bash_overrides_config_deny() {
    // arrange — config.bash.deny = ["rm"] + skill_perms = {bash=Allow}. skill
    // 정책 step 2 가 step 3 (config Deny) 보다 우선.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&[], &["rm"]),
        skill_perms.clone(),
    );
    handle_sharing(&skill_perms)
        .activate(skill_perms_with("bash", SkillPermissionRule::Allow))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm -rf foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — skill Allow 가 config Deny override.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn skill_permissions_category_absent_falls_through_to_config() {
    // arrange — skill_perms = empty (= 어떤 category 도 명시 부재) + config
    // .bash.allow = ["git"] + bash 호출. step 2 부재 → step 3 (config Allow).
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&["git"], &[]),
        skill_perms.clone(),
    );
    handle_sharing(&skill_perms)
        .activate(SkillPermissions::default())
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"git status"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — config 분기 Allow.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn skill_permissions_deactivate_restores_config_only() {
    // arrange — handle.activate → handle.deactivate → bash deny config 만 적용.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&[], &["rm"]),
        skill_perms.clone(),
    );
    let handle = handle_sharing(&skill_perms);
    handle
        .activate(skill_perms_with("bash", SkillPermissionRule::Allow))
        .await;
    handle.deactivate().await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm bar"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — deactivate 후 config bash.deny 자연 진입.
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

// ---- match_skill_perms category 분기 회귀 ----

#[tokio::test]
async fn skill_permissions_deny_write_returns_user_denied() {
    // arrange — skill_perms = {write=Deny} + write 호출 → step 2 Deny.
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_default(), skill_perms.clone());
    handle_sharing(&skill_perms)
        .activate(skill_perms_with("write", SkillPermissionRule::Deny))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("write", r#"{"path":"/etc/passwd"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

#[tokio::test]
async fn skill_permissions_allow_mcp_returns_none() {
    // arrange — skill_perms = {mcp=Allow} + non-builtin tool 호출. step 2 Allow.
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_default(), skill_perms.clone());
    handle_sharing(&skill_perms)
        .activate(skill_perms_with("mcp", SkillPermissionRule::Allow))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("read_file", r#"{"path":"foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(None, decision);
}

#[tokio::test]
async fn skill_permissions_other_category_falls_through_to_config() {
    // arrange — skill_perms 활성이지만 `read` tool 은 `Other` category →
    // match_skill_perms 가 fall-through → step 4 (allow_list / prompt).
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_default(),
        skill_perms.clone(),
    ));
    handle_sharing(&skill_perms)
        .activate(skill_perms_with("bash", SkillPermissionRule::Deny))
        .await;
    let ui_channel = channel.clone();
    let ui = tokio::spawn(async move {
        ui_channel.request.notified().await;
        let mut s = ui_channel.state.lock().await;
        s.pending.as_mut().unwrap().decision = Some(PermissionDecision::AllowOnce);
        drop(s);
        ui_channel.decision.notify_one();
    });
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("read", r#"{"path":"x"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert — skill 분기 부재 → prompt → AllowOnce.
    assert_eq!(None, decision);
}

// ---- FUG-97 — match_skill_perms 의 None state 단위 가드 ----

/// FUG-97 Q5 — `skill_perms.read() = None` (= SkillPermissionHandle 비활성)
/// 자리 모든 category 가 `None` 반환. 즉 step 2 fall-through 자리 — 후속
/// step 3-5 의 layered policy 자연 진입. FUG-77 시나리오 9 의 "skill 활성만
/// → 자동 allow" 회귀 가설의 단위 가드 — `match_skill_perms` 가 *config 정책
/// 우회 자리* 아님을 박는 명제.
#[tokio::test]
async fn match_skill_perms_with_none_state_returns_none_for_all_categories() {
    // arrange — skill_perms = None (= shared() 의 기본).
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel, policy_allow_all(), skill_perms);

    // act — 4 category 각 자리 호출.
    let bash = behavior.match_skill_perms(ToolCategory::Bash).await;
    let write = behavior.match_skill_perms(ToolCategory::Write).await;
    let mcp = behavior.match_skill_perms(ToolCategory::Mcp).await;
    let other = behavior.match_skill_perms(ToolCategory::Other).await;

    // assert — 모든 category 가 None (= step 2 fall-through).
    assert_eq!(None, bash);
    assert_eq!(None, write);
    assert_eq!(None, mcp);
    assert_eq!(None, other);
}
