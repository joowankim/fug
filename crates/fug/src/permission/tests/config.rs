use tokio_util::sync::CancellationToken;

use super::super::*;
use super::fixtures::*;

#[tokio::test]
async fn config_bash_allow_first_token_match_returns_none_without_prompt() {
    // arrange — `bash.allow = ["git"]` + `command: "git status"` → first
    // token "git" 매치 → Allow.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&["git"], &[]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"git status"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(None, decision);
    assert!(channel.state.lock().await.pending.is_none());
}

#[tokio::test]
async fn config_bash_deny_first_token_match_returns_user_denied() {
    // arrange — `bash.deny = ["rm"]` + `rm -rf` → Deny.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&[], &["rm"]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm -rf foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

#[tokio::test]
async fn config_bash_no_match_falls_through_to_prompt() {
    // arrange — `bash.allow = ["git"]` + `ls -la` → 미매치 → fall-through →
    // prompt 진입. UI 가 AllowOnce 결정.
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&["git"], &[]),
        skill_perms.clone(),
    ));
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
    let call = ToolCallView::new("bash", r#"{"command":"ls -la"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert — fall-through → prompt → AllowOnce → None.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn config_write_scope_prefix_match_returns_none() {
    // arrange — `write.scope` 안 cwd 자리. cwd 의 절대 경로를 scope 로 두면
    // 어떤 path 든 prefix 매치 자연.
    let cwd = std::env::current_dir().expect("cwd");
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_write(vec![cwd.clone()]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    // cwd 안 임시 파일 자리 — 부재 자연. canonicalize_for_match 가 parent
    // (cwd) canonicalize + filename 합성 → cwd prefix 매치.
    let path_str = cwd.join("ephemeral_target.txt");
    let args = format!(r#"{{"path":"{}"}}"#, path_str.display());
    let call = ToolCallView::new("write", &args);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(None, decision);
}

#[tokio::test]
async fn config_write_scope_no_match_returns_user_denied() {
    // arrange — `write.scope = [/tmp]` + path = `/var/log/foo` → 미매치 → Deny.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_write(vec![PathBuf::from("/tmp")]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("write", r#"{"path":"/var/log/foo.txt"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

#[tokio::test]
async fn config_mcp_allow_name_match_returns_none() {
    // arrange — `mcp.allow = ["read_file"]` + tool `read_file` (non-builtin).
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_mcp(&["read_file"], &[]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("read_file", r#"{"path":"foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(None, decision);
}

#[tokio::test]
async fn config_mcp_deny_name_match_returns_user_denied() {
    // arrange — `mcp.deny = ["delete_file"]`.
    let (channel, skill_perms) = shared();
    let behavior = PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_mcp(&[], &["delete_file"]),
        skill_perms.clone(),
    );
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("delete_file", "{}");

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

#[tokio::test]
async fn config_read_tool_falls_through_to_prompt_when_no_match() {
    // arrange — `read` 는 ToolCategory::Other → 모든 config 분기 부재 →
    // fall-through. UI 가 AllowOnce.
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_mcp(&["read_file"], &[]),
        skill_perms.clone(),
    ));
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
    let call = ToolCallView::new("read", r#"{"path":"foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert — read 는 mcp 분기 진입 0 → prompt.
    assert_eq!(None, decision);
}

#[tokio::test]
async fn config_bash_allow_with_invalid_json_args_falls_through_to_prompt() {
    // arrange — bash + args JSON 깨짐 → `match_bash` None → fall-through.
    let (channel, skill_perms) = shared();
    let behavior = Arc::new(PermissionPromptBehavior::new(
        channel.clone(),
        policy_with_bash(&["git"], &[]),
        skill_perms.clone(),
    ));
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
    let call = ToolCallView::new("bash", "not-json");

    // act
    let decision = behavior.before_tool(&call, &ctx).await;
    ui.await.unwrap();

    // assert
    assert_eq!(None, decision);
}
