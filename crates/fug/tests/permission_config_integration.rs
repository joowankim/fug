//! `permission_config_integration` (FUG-67) — `PermissionPromptBehavior` 의
//! *config + skill + yolo* 합성을 외부 사용자 관점에서 회귀.
//!
//! 검증 자리:
//! - `config_bash_allow_blocks_prompt_for_listed_command` — config.bash.allow +
//!   bash call → prompt 0.
//! - `config_yolo_via_cli_overrides_all_policy` — `PermissionPolicy::AllowAll`
//!   가 config Deny / skill Deny 모두 우회.
//! - `skill_permissions_deny_overrides_config_allow` — skill 의 Deny 가 config
//!   의 Allow 보다 우선 (M3 정합 — step 2 > step 3).
//! - `mcp_tool_permission_prompt_with_mock_registry` — mock MCP tool 을
//!   `register_erased(Box::new(MockTool))` 로 등록한 후 mcp.deny 분기 회귀
//!   (D9 (A) — 별 task 의존 0 narrow 검증).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use fug_kernel::{ErasedTool, HookCtx, ToolCallView, ToolExecCtx};
use fug_loop::chat::{ChatBehavior, ChatToolRegistry};
use fug_types::{BlockReason, CancelSafety, ToolError, ToolSchema};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use fug::permission::{
    BashPolicy, ConfiguredPolicy, McpPolicy, PermissionPolicy, PermissionPromptBehavior,
    PermissionState, PromptChannel, SkillPermissionHandle, SkillPermissionRule, SkillPermissions,
    WritePolicy,
};

fn build_behavior(
    policy: PermissionPolicy,
) -> (
    PermissionPromptBehavior,
    Arc<Mutex<PermissionState>>,
    SkillPermissionHandle,
) {
    let channel = PromptChannel::new();
    let state = channel.state.clone();
    let (skill_perms_state, handle) = SkillPermissionHandle::new();
    let behavior = PermissionPromptBehavior::new(channel, policy, skill_perms_state);
    (behavior, state, handle)
}

fn policy_with_bash_allow(allow: &[&str]) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy::new(
        BashPolicy::new(
            allow.iter().map(|s| (*s).to_string()).collect(),
            Default::default(),
        ),
        WritePolicy::default(),
        McpPolicy::default(),
    )))
}

fn policy_with_bash_deny(deny: &[&str]) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy::new(
        BashPolicy::new(
            Default::default(),
            deny.iter().map(|s| (*s).to_string()).collect(),
        ),
        WritePolicy::default(),
        McpPolicy::default(),
    )))
}

fn policy_with_mcp_deny(deny: &[&str]) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy::new(
        BashPolicy::default(),
        WritePolicy::default(),
        McpPolicy::new(
            Default::default(),
            deny.iter().map(|s| (*s).to_string()).collect(),
        ),
    )))
}

#[tokio::test]
async fn config_bash_allow_blocks_prompt_for_listed_command() {
    // arrange — `bash.allow = ["git"]` + `git status`.
    let (behavior, state, _handle) = build_behavior(policy_with_bash_allow(&["git"]));
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"git status"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — Allow 분기 → None + pending 0.
    assert_eq!(None, decision);
    assert!(state.lock().await.pending.is_none());
}

#[tokio::test]
async fn config_yolo_via_cli_overrides_all_policy() {
    // arrange — `PermissionPolicy::AllowAll` (= `--yolo` 또는 env / config의
    // auto_allow). 동시에 skill_perms 도 Deny 활성 — 모든 분기 우회 회귀.
    let (behavior, state, handle) = build_behavior(PermissionPolicy::AllowAll);
    handle
        .activate(SkillPermissions::new(HashMap::from([(
            "bash".to_string(),
            SkillPermissionRule::Deny,
        )])))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm -rf /"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — AllowAll 가 step 1 즉시 None — skill / config 분기 진입 0.
    assert_eq!(None, decision);
    assert!(state.lock().await.pending.is_none());
}

#[tokio::test]
async fn skill_permissions_deny_overrides_config_allow() {
    // arrange — config.bash.allow = ["git"] + skill_perms = {bash=Deny}. skill
    // step 2 가 config step 3 보다 우선.
    let (behavior, state, handle) = build_behavior(policy_with_bash_allow(&["git"]));
    handle
        .activate(SkillPermissions::new(HashMap::from([(
            "bash".to_string(),
            SkillPermissionRule::Deny,
        )])))
        .await;
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"git status"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — skill Deny 우선 → UserDenied + pending 0.
    assert_eq!(Some(BlockReason::UserDenied), decision);
    assert!(state.lock().await.pending.is_none());

    // 보너스 — deactivate 후 config 만 적용 (Allow 자연 복원).
    handle.deactivate().await;
    let decision_after = behavior.before_tool(&call, &ctx).await;
    assert_eq!(None, decision_after);
}

#[tokio::test]
async fn mcp_tool_permission_prompt_with_mock_registry() {
    // arrange — D9 (A) — mock MCP tool 을 `register_erased(Box::new(_))` 으로
    // ChatToolRegistry 에 직접 등록. PermissionPromptBehavior 의 mcp 분기 매칭
    // 검증 — *MCP tool 도 동일 before_tool slot 거침* 의 narrow 회귀.
    //
    // 본 test 의 의도 = *registry 등록 성공* + *그 tool name 으로 mcp.deny 분기
    // 진입* 두 자리 묶음. MCP 프로토콜 자체 회귀는 FUG-65 자리.
    let mut registry = ChatToolRegistry::new();
    registry
        .register_erased(Box::new(MockMcpTool {
            name: "delete_file".to_string(),
        }))
        .expect("register mock mcp tool");
    assert!(registry.find("delete_file").is_some());

    let (behavior, _state, _handle) = build_behavior(policy_with_mcp_deny(&["delete_file"]));
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("delete_file", r#"{"path":"foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — mcp.deny 직접 매칭 → UserDenied.
    assert_eq!(Some(BlockReason::UserDenied), decision);
}

#[tokio::test]
async fn config_bash_deny_blocks_prompt_for_listed_command() {
    // arrange — `bash.deny = ["rm"]` + `rm -rf foo`.
    let (behavior, state, _handle) = build_behavior(policy_with_bash_deny(&["rm"]));
    let cancel = CancellationToken::new();
    let ctx = HookCtx::new(&cancel);
    let call = ToolCallView::new("bash", r#"{"command":"rm -rf foo"}"#);

    // act
    let decision = behavior.before_tool(&call, &ctx).await;

    // assert — Deny 즉시 차단 + prompt 0.
    assert_eq!(Some(BlockReason::UserDenied), decision);
    assert!(state.lock().await.pending.is_none());
}

/// Mock MCP tool — `ErasedTool` 직접 구현 (FUG-65 `McpTool` 패턴 narrow 모방).
/// `register_erased(Box::new(MockMcpTool))` 의 진입점 — name / schema /
/// validate / execute 4 메서드만.
///
/// 본 test 안에서는 *registry 등록 + before_tool 진입* 만 검증 — `execute_erased_value`
/// 는 호출되지 0 (before_tool 차단).
struct MockMcpTool {
    name: String,
}

#[async_trait]
impl ErasedTool for MockMcpTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name.clone(),
            description: "mock MCP tool for FUG-67 test".to_string(),
            input_schema: r#"{"type":"object"}"#.to_string(),
        }
    }
    fn cancel_safety(&self) -> CancelSafety {
        CancelSafety::Unsafe
    }
    fn validate_args(&self, raw: &str) -> Result<Value, ToolError> {
        serde_json::from_str(raw).map_err(|e| ToolError::InvalidArgs { msg: e.to_string() })
    }
    async fn execute_erased_value(
        &self,
        _args: Value,
        _ctx: &ToolExecCtx<'_>,
    ) -> Result<Value, ToolError> {
        Ok(Value::Null)
    }
}
