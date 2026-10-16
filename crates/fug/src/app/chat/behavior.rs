//! `AppBehavior` — fug 의 *합성 `ChatBehavior`*.
//!
//! `IdleChatBuilder.behavior(...)` 의 typestate slot 이 1개 (η-2b) 라 *여러
//! behavior 동시 사용 불가*. `fug-loop/README.md` (η-2d) 의 *합성 패턴*
//! ("사용자가 자기 합성 ChatBehavior 작성") 정합 — 본 struct 가 그 패턴의
//! fug 측 reference 구현.
//!
//! 5 합성:
//! - `QuitBehavior` (η-2d) → `should_stop` 위임.
//! - `SkillPolicyBehavior` (FUG-63) → `before_tool` 1차 — skill turn 의 *허용
//!   tool subset* 강제. set 외 호출은 `PolicyViolation` 즉시 차단 (permission
//!   prompt 거치지 않음).
//! - `PermissionPromptBehavior` (본 crate `permission` 모듈) → `before_tool` 2차
//!   — skill 통과 후 사용자 확인 prompt.
//! - `Option<CompactingBehavior>` (η-2c) → `transform_context` 위임 (Some 시),
//!   None 이면 passthrough.
//! - `SkillOutputLimitsBehavior` (FUG-64) → `after_tool` 위임 — skill turn 동안
//!   tool 결과 size cap 매칭 + spill to file. cap 미적용 자리는 passthrough.
//!
//! `before_tool` 합성 순서 (M8 정합) = **skill_policy → permission**. skill
//! 정책 위반은 *사용자 confirm UX 0* — 책임 분리.

use async_trait::async_trait;

use fug_loop::chat::{ChatBehavior, CompactingBehavior, QuitBehavior};
use fug_kernel::{HookCtx, ToolCallView};
use fug_types::{AgentMessage, BlockReason, Committed, NoCustom, ToolResult, ToolResultOverride};
use serde_json::Value;

use crate::app::chat::skill_output_limits::SkillOutputLimitsBehavior;
use crate::app::chat::skill_policy::SkillPolicyBehavior;
use crate::permission::PermissionPromptBehavior;

/// fug 의 합성 ChatBehavior — 5 sub-behavior 보유 (size-limits.md
/// *struct field ≤7 권장* 정합).
///
/// field 는 `pub(crate)` — 합성 invariant (모든 sub-behavior 동시 활성) 가 외부
/// 에서 *부분 swap* 으로 깨지지 않도록 캡슐화. 외부 생성은 `new` 만.
pub struct AppBehavior {
    pub(crate) quit: QuitBehavior,
    pub(crate) skill_policy: SkillPolicyBehavior,
    pub(crate) permission: PermissionPromptBehavior,
    pub(crate) compacting: Option<CompactingBehavior>,
    pub(crate) skill_output_limits: SkillOutputLimitsBehavior,
}

impl AppBehavior {
    pub fn new(
        quit: QuitBehavior,
        skill_policy: SkillPolicyBehavior,
        permission: PermissionPromptBehavior,
        compacting: Option<CompactingBehavior>,
        skill_output_limits: SkillOutputLimitsBehavior,
    ) -> Self {
        Self {
            quit,
            skill_policy,
            permission,
            compacting,
            skill_output_limits,
        }
    }
}

#[async_trait]
impl ChatBehavior<NoCustom> for AppBehavior {
    async fn should_stop(&self, ctx: &HookCtx<'_>) -> bool {
        <QuitBehavior as ChatBehavior<NoCustom>>::should_stop(&self.quit, ctx).await
    }

    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        // M8 — skill 정책 위반은 permission prompt 거치지 않고 즉시 차단.
        if let Some(reason) = self.skill_policy.before_tool(call, ctx).await {
            return Some(reason);
        }
        self.permission.before_tool(call, ctx).await
    }

    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<NoCustom>>],
        ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<NoCustom>>> {
        match &self.compacting {
            Some(c) => c.transform_context(transcript, ctx).await,
            None => transcript.to_vec(),
        }
    }

    /// FUG-64 — `SkillOutputLimitsBehavior` 에 위임. skill turn 동안 active 면 cap
    /// 매칭 + spill, 외 자리는 passthrough (None 반환).
    async fn after_tool(
        &self,
        tool_name: &str,
        result: &ToolResult<Value>,
        ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        self.skill_output_limits
            .after_tool(tool_name, result, ctx)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use std::collections::HashMap;

    use fug_types::{AgentMessage, NoCustom, Partial, SessionId, ToolCallId};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use crate::app::chat::skill_output_limits::{OutputLimits, SkillOutputLimitsHandle};
    use crate::permission::{
        BashPolicy, ConfiguredPolicy, McpPolicy, PermissionDecision, PermissionPolicy,
        PermissionPromptBehavior, PromptChannel, SkillPermissionHandle, SkillPermissionRule,
        SkillPermissions, WritePolicy,
    };

    use super::*;

    fn dummy_permission() -> PermissionPromptBehavior {
        // FUG-67 — `AllowAll` variant 로 prompt path 회피 (기존 의도 보존). skill_perms
        // state 는 *비활성 None* 으로 충분.
        let skill_perms = Arc::new(tokio::sync::RwLock::new(None));
        PermissionPromptBehavior::new(PromptChannel::new(), PermissionPolicy::AllowAll, skill_perms)
    }

    /// FUG-97 — `Configured` policy 로 *실 4 step layered path* 통과 시키는
    /// helper. dummy 의 `AllowAll` 은 step 1 즉시 반환이라 step 2-5 합성을
    /// 검증할 수 없다. `policy` 는 호출자가 sub-policy 직접 명시 (`bash.deny`
    /// 등) 또는 `PermissionPolicy::default()` (= 빈 sub-policy) 로 prompt 도달.
    fn configured_permission(
        policy: PermissionPolicy,
    ) -> (PermissionPromptBehavior, PromptChannel, SkillPermissionHandle) {
        let channel = PromptChannel::new();
        let (skill_perms_state, skill_handle) = SkillPermissionHandle::new();
        let behavior =
            PermissionPromptBehavior::new(channel.clone(), policy, skill_perms_state);
        (behavior, channel, skill_handle)
    }

    /// FUG-97 — `bash.deny = ["rm"]` 의 `Configured` policy 합성. sub-policy
    /// 명시의 boilerplate 회피.
    fn policy_with_bash_deny(deny: &[&str]) -> PermissionPolicy {
        PermissionPolicy::Configured(Box::new(ConfiguredPolicy::new(
            BashPolicy::new(
                std::collections::HashSet::new(),
                deny.iter().map(|s| (*s).to_string()).collect(),
            ),
            WritePolicy::default(),
            McpPolicy::default(),
        )))
    }

    /// FUG-97 — `behavior, channel, skill_policy_handle, skill_permission_handle`
    /// 4-tuple. *real PermissionPromptBehavior* + SkillPolicyBehavior (둘 다
    /// handle 보유) — *AppBehavior 합성 시점* 의 layered policy 회귀 가드.
    fn make_behavior_with_real_permission(
        policy: PermissionPolicy,
    ) -> (
        AppBehavior,
        PromptChannel,
        crate::app::chat::skill_policy::SkillPolicyHandle,
        SkillPermissionHandle,
    ) {
        let (quit, _quit_handle) = QuitBehavior::new();
        let (skill_policy, skill_policy_handle) = SkillPolicyBehavior::new();
        let (skill_output_limits, _output_limits_handle) =
            SkillOutputLimitsBehavior::new(&sample_session_id());
        let (permission, channel, skill_permission_handle) = configured_permission(policy);
        let behavior = AppBehavior::new(
            quit,
            skill_policy,
            permission,
            None,
            skill_output_limits,
        );
        (behavior, channel, skill_policy_handle, skill_permission_handle)
    }

    fn skill_perms_with(category: &str, rule: SkillPermissionRule) -> SkillPermissions {
        let mut entries = HashMap::new();
        entries.insert(category.to_string(), rule);
        SkillPermissions::new(entries)
    }

    fn sample_session_id() -> SessionId {
        SessionId("test_app_behavior".to_string())
    }

    fn make_behavior(compacting: Option<CompactingBehavior>) -> AppBehavior {
        let (quit, _quit_handle) = QuitBehavior::new();
        let (skill_policy, _skill_handle) = SkillPolicyBehavior::new();
        let (skill_output_limits, _output_limits_handle) =
            SkillOutputLimitsBehavior::new(&sample_session_id());
        AppBehavior::new(
            quit,
            skill_policy,
            dummy_permission(),
            compacting,
            skill_output_limits,
        )
    }

    /// 신규 test 자리에서 *SkillPolicyHandle 보유* 가 필요한 경우 — 회귀
    /// (activate / deactivate 분기) 검증 자리.
    fn make_behavior_with_skill_handle(
        compacting: Option<CompactingBehavior>,
    ) -> (AppBehavior, crate::app::chat::skill_policy::SkillPolicyHandle) {
        let (quit, _quit_handle) = QuitBehavior::new();
        let (skill_policy, skill_handle) = SkillPolicyBehavior::new();
        let (skill_output_limits, _output_limits_handle) =
            SkillOutputLimitsBehavior::new(&sample_session_id());
        let behavior = AppBehavior::new(
            quit,
            skill_policy,
            dummy_permission(),
            compacting,
            skill_output_limits,
        );
        (behavior, skill_handle)
    }

    /// FUG-64 — `SkillOutputLimitsHandle` 보유 자리. after_tool delegation 회귀 자리.
    fn make_behavior_with_output_limits_handle() -> (AppBehavior, SkillOutputLimitsHandle) {
        let (quit, _quit_handle) = QuitBehavior::new();
        let (skill_policy, _skill_handle) = SkillPolicyBehavior::new();
        let (skill_output_limits, output_limits_handle) =
            SkillOutputLimitsBehavior::new(&sample_session_id());
        let behavior = AppBehavior::new(
            quit,
            skill_policy,
            dummy_permission(),
            None,
            skill_output_limits,
        );
        (behavior, output_limits_handle)
    }

    #[tokio::test]
    async fn should_stop_defaults_to_false_before_request_quit() {
        // arrange
        let behavior = make_behavior(None);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let stop = behavior.should_stop(&ctx).await;

        // assert
        assert!(!stop);
    }

    #[tokio::test]
    async fn should_stop_returns_true_after_handle_request_quit() {
        // arrange
        let (quit, handle) = QuitBehavior::new();
        let (skill_policy, _skill_handle) = SkillPolicyBehavior::new();
        let (skill_output_limits, _output_limits_handle) =
            SkillOutputLimitsBehavior::new(&sample_session_id());
        let behavior = AppBehavior::new(
            quit,
            skill_policy,
            dummy_permission(),
            None,
            skill_output_limits,
        );
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        handle.request_quit();
        let stop = behavior.should_stop(&ctx).await;

        // assert
        assert!(stop);
    }

    #[tokio::test]
    async fn before_tool_delegates_to_permission_auto_allow() {
        // arrange — auto_allow=true PermissionPromptBehavior → 항상 None.
        let behavior = make_behavior(None);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("echo", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert
        assert!(decision.is_none());
    }

    #[tokio::test]
    async fn transform_context_passthrough_when_compacting_is_none() {
        // arrange
        let behavior = make_behavior(None);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let msg = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let transcript = vec![msg];

        // act
        let result = behavior.transform_context(&transcript, &ctx).await;

        // assert — passthrough clone.
        assert_eq!(transcript, result);
    }

    #[tokio::test]
    async fn transform_context_delegates_to_compacting_when_some() {
        // arrange — keep_last 1 → 마지막 1개만 유지.
        let behavior = make_behavior(Some(CompactingBehavior { keep_last: 1 }));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let a = Partial(AgentMessage::<NoCustom>::User("a".into())).commit();
        let b = Partial(AgentMessage::<NoCustom>::User("b".into())).commit();
        let transcript = vec![a, b.clone()];

        // act
        let result = behavior.transform_context(&transcript, &ctx).await;

        // assert — CompactingBehavior 가 마지막 1개만 keep.
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], b);
    }

    // ---- FUG-63 — skill_policy 합성 회귀 ----

    #[tokio::test]
    async fn before_tool_blocks_when_skill_policy_active_and_tool_unlisted() {
        // arrange — skill_policy 활성 (read 만 허용) + bash 호출.
        let (behavior, skill_handle) = make_behavior_with_skill_handle(None);
        let mut allowed = std::collections::HashSet::new();
        allowed.insert("read".to_string());
        skill_handle.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — skill_policy 가 먼저 차단 (permission prompt 거치지 않음).
        assert_eq!(Some(BlockReason::PolicyViolation), decision);
    }

    #[tokio::test]
    async fn before_tool_passes_to_permission_when_tool_in_skill_subset() {
        // arrange — skill_policy 활성 (bash 허용) + bash 호출 → permission 위임.
        let (behavior, skill_handle) = make_behavior_with_skill_handle(None);
        let mut allowed = std::collections::HashSet::new();
        allowed.insert("bash".to_string());
        skill_handle.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — skill set 통과 → permission 위임 → auto_allow → None.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn before_tool_passes_to_permission_when_skill_policy_inactive() {
        // arrange — skill_policy default state (None) + 임의 tool 호출.
        let (behavior, _skill_handle) = make_behavior_with_skill_handle(None);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("anything", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — skill_policy None → permission 위임 → auto_allow → None.
        assert_eq!(None, decision);
    }

    // ---- FUG-64 — skill_output_limits delegation 회귀 ----

    #[tokio::test]
    async fn after_tool_returns_none_when_skill_output_limits_inactive() {
        // arrange — handle 활성 0 (= default state).
        let (behavior, _handle) = make_behavior_with_output_limits_handle();
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = ToolResult {
            call_id: ToolCallId("c1".into()),
            details: json!({"out": "small"}),
            is_error: false,
        };

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — passthrough (active=None).
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn after_tool_delegates_to_skill_output_limits_and_returns_override() {
        // arrange — handle 활성 (10B cap) + 큰 result.
        let (behavior, handle) = make_behavior_with_output_limits_handle();
        let limits = OutputLimits::new(Some(10), HashMap::new());
        handle.activate(limits).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = ToolResult {
            call_id: ToolCallId("c_big".into()),
            details: serde_json::Value::String("x".repeat(1024)),
            is_error: false,
        };

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — delegation 자리 → override 발사 (cap 초과).
        assert!(decision.is_some());
    }

    // ---- FUG-97 — skill layered policy 의 단독 효과 분해 + 부재 fallback ----
    //
    // FUG-77 시나리오 9 의 부수 발견 (`permissions:` 부재 시 prompt 미표시)
    // 의 *의도 확정* 자리. 4 명제 검증:
    // - `tools:` 단독 → SkillPolicyBehavior 가 PolicyViolation 차단 (permission
    //   layer 도달 부재 — 시나리오 4/8 의 실 root cause).
    // - `permissions:` 단독 → PermissionPromptBehavior step 2 가 UserDenied
    //   차단 (`SkillPolicyBehavior` 부재 자리도 단독 효과).
    // - 둘 다 부재 → step 2 fall-through → config (빈) fall-through → allow_list
    //   (빈) fall-through → step 5 prompt 도달 (FUG-97 핵심 명제: *자동 allow
    //   아님*).
    // - skill `permissions: bash=allow` → config bash deny 우회 (FUG-67 의
    //   *override 우선* 원칙 회귀).

    /// FUG-97 Q1 — Fixture A 의 `tools: [read]` 단독 효과. *Configured*
    /// permission policy + bash 호출 자리에서도 SkillPolicyBehavior 가
    /// PolicyViolation 으로 먼저 차단. permission layer 의 step 2-5 도달 부재.
    /// (dummy AllowAll permission 의 기존 회귀 `before_tool_blocks_when_skill_
    /// policy_active_and_tool_unlisted` 보다 강한 명제 — permission 이 *차단
    /// 가능 상태* 였어도 SkillPolicyBehavior 가 우선.)
    #[tokio::test]
    async fn before_tool_with_only_tools_whitelist_blocks_via_policy_violation() {
        // arrange — tools=[read] (skill_policy 활성) + permissions 부재
        // (skill_perms = None) + config 의 bash.deny=[rm] (permission 분기도
        // 차단 가능한 구성). bash 호출.
        let (behavior, _channel, skill_policy_handle, _skill_permission_handle) =
            make_behavior_with_real_permission(policy_with_bash_deny(&["rm"]));
        let mut allowed = std::collections::HashSet::new();
        allowed.insert("read".to_string());
        skill_policy_handle.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", r#"{"command":"rm -rf /"}"#);

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — SkillPolicyBehavior 의 PolicyViolation 이 *우선*.
        // permission 이 도달했을 때 반환했을 UserDenied 가 아닌 PolicyViolation
        // 으로 차단.
        assert_eq!(Some(BlockReason::PolicyViolation), decision);
    }

    /// FUG-97 Q2 — Fixture A 의 `permissions: bash=deny` 단독 효과. `tools:`
    /// 부재 (skill_policy 비활성) 자리도 PermissionPromptBehavior 의 step 2
    /// 가 단독으로 UserDenied 차단. (FUG-92 의 후속 turn 정책 유지 보존
    /// 회귀 정합.)
    #[tokio::test]
    async fn before_tool_with_only_skill_permissions_deny_blocks_via_user_denied() {
        // arrange — tools 부재 + permissions={bash=Deny} + 빈 config + bash 호출.
        let (behavior, channel, _skill_policy_handle, skill_permission_handle) =
            make_behavior_with_real_permission(PermissionPolicy::default());
        skill_permission_handle
            .activate(skill_perms_with("bash", SkillPermissionRule::Deny))
            .await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", r#"{"command":"ls"}"#);

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — step 2 의 UserDenied + prompt 미진입.
        assert_eq!(Some(BlockReason::UserDenied), decision);
        assert!(channel.state.lock().await.pending.is_none());
    }

    /// FUG-97 Q3 (핵심 명제) — skill 활성만 (`tools: None` + `permissions:
    /// None`) 자리 + 빈 config + 빈 allow_list → step 2 fall-through → step
    /// 3 config 매칭 부재 → step 4 allow_list 부재 → step 5 *prompt 도달*.
    /// 즉 `permissions:` 부재 ≠ 자동 allow. PromptChannel 에 pending request
    /// set + UI 의 AllowOnce 결정 후 `None` 반환.
    #[tokio::test]
    async fn before_tool_with_skill_active_but_no_permissions_falls_through_to_prompt() {
        // arrange — skill_policy / skill_permission 둘 다 비활성 (None) + 빈
        // config + bash 호출. FUG-97 재현 환경 가설 1-4 가 부재할 때의 정상
        // 흐름.
        let (behavior, channel, _skill_policy_handle, _skill_permission_handle) =
            make_behavior_with_real_permission(PermissionPolicy::default());
        let ui_channel = channel.clone();
        let ui = tokio::spawn(async move {
            ui_channel.request.notified().await;
            let mut state = ui_channel.state.lock().await;
            state.pending.as_mut().unwrap().decision = Some(PermissionDecision::AllowOnce);
            drop(state);
            ui_channel.decision.notify_one();
        });
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", r#"{"command":"ls"}"#);

        // act
        let decision = behavior.before_tool(&call, &ctx).await;
        ui.await.unwrap();

        // assert — step 5 prompt 도달 + AllowOnce → None. *자동 allow 부재*
        // 가 본 회귀의 핵심.
        assert_eq!(None, decision);
    }

    /// FUG-97 Q4 — skill `permissions: bash=allow` 가 config 의 `bash.deny`
    /// 보다 우선 (FUG-67 의 *opt-in override* 원칙). step 2 매칭 → Allow →
    /// step 3 (config Deny) 우회. (`skill_permissions_allow_bash_overrides_
    /// config_deny` 의 AppBehavior 합성 자리 버전.)
    #[tokio::test]
    async fn before_tool_with_skill_permissions_allow_overrides_config_deny() {
        // arrange — config.bash.deny=[rm] + skill_permissions={bash=Allow} +
        // `rm -rf foo` 호출.
        let (behavior, _channel, _skill_policy_handle, skill_permission_handle) =
            make_behavior_with_real_permission(policy_with_bash_deny(&["rm"]));
        skill_permission_handle
            .activate(skill_perms_with("bash", SkillPermissionRule::Allow))
            .await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", r#"{"command":"rm -rf foo"}"#);

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — skill Allow 가 config Deny override → None.
        assert_eq!(None, decision);
    }
}
