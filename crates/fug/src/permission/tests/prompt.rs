use tokio_util::sync::CancellationToken;

use super::super::*;
use super::fixtures::*;

#[tokio::test]
async fn auto_allow_returns_none_without_prompt() {
    // arrange
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_allow_all(), skill_perms.clone());
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("echo", r#"{"text":"hi"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — pending 도 채워지지 않음.
    assert!(decision.is_none());
    assert!(channel.state.lock().await.pending.is_none());
}

#[tokio::test]
async fn allow_list_hit_returns_none_without_prompt() {
    // arrange — allow_list 에 미리 등록.
    let (channel, skill_perms) = shared();
    channel.state.lock().await.allow_list.insert("echo".to_string());
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_default(), skill_perms.clone());
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("echo", "{}");

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert!(decision.is_none());
    assert!(channel.state.lock().await.pending.is_none());
}

#[tokio::test]
async fn ui_allow_once_returns_none_and_keeps_allow_list_empty() {
    // arrange
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_default(),
        skill_perms.clone(),
    ));

    // act — UI 측 task spawn.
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
    let call = ToolCallView::new("echo", "{}");
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert
    assert!(decision.is_none());
    let s = channel.state.lock().await;
    assert!(s.allow_list.is_empty());
    assert!(s.pending.is_none());
}

#[tokio::test]
async fn ui_allow_always_returns_none_and_extends_allow_list() {
    // arrange
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_default(),
        skill_perms.clone(),
    ));
    let ui_channel = channel.clone();

    // act
    let ui = tokio::spawn(async move {
        ui_channel.request.notified().await;
        let mut s = ui_channel.state.lock().await;
        s.pending.as_mut().unwrap().decision = Some(PermissionDecision::AllowAlways);
        drop(s);
        ui_channel.decision.notify_one();
    });
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("read_file", r#"{"path":"foo"}"#);
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert
    assert!(decision.is_none());
    let s = channel.state.lock().await;
    assert!(s.allow_list.contains("read_file"));
}

#[tokio::test]
async fn ui_deny_returns_user_denied_block_reason() {
    // arrange
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_default(),
        skill_perms.clone(),
    ));
    let ui_channel = channel.clone();

    // act
    let ui = tokio::spawn(async move {
        ui_channel.request.notified().await;
        let mut s = ui_channel.state.lock().await;
        s.pending.as_mut().unwrap().decision = Some(PermissionDecision::Deny);
        drop(s);
        ui_channel.decision.notify_one();
    });
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"cmd":"rm -rf /"}"#);
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert
    assert_eq!(decision, Some(BlockReason::UserDenied));
    let s = channel.state.lock().await;
    // Deny 시 allow_list 변경 0.
    assert!(!s.allow_list.contains("bash"));
    assert!(s.pending.is_none());
}

#[tokio::test]
async fn cancel_during_prompt_returns_user_denied_and_clears_pending() {
    // arrange
    let (channel, skill_perms) = shared();
    let behavior =
        PermissionPromptBehavior::new(channel.clone(), policy_default(), skill_perms.clone());
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", "{}");

    // act — behavior 는 별 task 안에서 prompt 대기, main 이 cancel.
    let cancel_clone = cancel.clone();
    let ui_channel = channel.clone();
    let cancel_task = tokio::spawn(async move {
        ui_channel.request.notified().await;
        cancel_clone.cancel();
    });
    let decision = behavior.before_tool(&call, &ctx).await;
    cancel_task.await.unwrap();

    // assert
    assert_eq!(decision, Some(BlockReason::UserDenied));
    assert!(channel.state.lock().await.pending.is_none());
}

#[tokio::test]
async fn prompt_sets_pending_with_tool_name_and_args() {
    // arrange — UI 가 pending peek 하는 시점 검증.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_default(),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("search", r#"{"q":"rust"}"#);

    // act — behavior 가 pending 채울 때까지 UI 가 await.
    let ui_channel = channel.clone();
    let inspected = tokio::spawn(async move {
        ui_channel.request.notified().await;
        let mut s = ui_channel.state.lock().await;
        let pending = s.pending.as_ref().expect("pending set by behavior");
        let snapshot = (pending.tool_name.clone(), pending.args_preview.clone());
        s.pending.as_mut().unwrap().decision = Some(PermissionDecision::AllowOnce);
        drop(s);
        ui_channel.decision.notify_one();
        snapshot
    });
    let decision = behavior.before_tool(&call, &ctx).await;
    let (name, args) = inspected.await.unwrap();

    // assert
    assert!(decision.is_none());
    assert_eq!(name, "search");
    assert_eq!(args, r#"{"q":"rust"}"#);
}

// ---- `--yolo` / `AllowAll` 자리 ----

#[tokio::test]
async fn allow_all_policy_returns_none_without_any_check() {
    // arrange — `PermissionPolicy::AllowAll` 자리 = `--yolo` / env / config
    // .auto_allow 의 합성 결과. bash.deny 같은 sub-policy 자리 부재 (variant
    // 자체가 sub-policy 보유 0) — step 1 즉시 None.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        PermissionPolicy::AllowAll,
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm -rf /"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — `AllowAll` 가 모든 분기 우회.
    assert_eq!(None, decision);
    assert!(channel.state.lock().await.pending.is_none());
}
