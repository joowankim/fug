//! `SkillPolicyBehavior` — skill turn 동안 *허용 tool name set* 강제 (FUG-63 D3).
//!
//! FUG-54 skill 시스템과 합류: skill frontmatter 의 `tools:` 필드 (commit 3 자리)
//! 가 *허용 set* 표현. 본 module 의 [`SkillPolicyBehavior`] 가
//! [`ChatBehavior::before_tool`] slot 에서 set membership 검사 — 외 호출은
//! `BlockReason::PolicyViolation` 으로 즉시 차단 (permission prompt 거치지 않음).
//!
//! 책임 분리 (M8 정합):
//! - `SkillPolicyBehavior` = *invariant 강제 지점* (read-only critical section)
//! - `SkillPolicyHandle` = *Application 측 set / clear 트리거* (RunLoop 가 skill
//!   dispatch 직후 [`SkillPolicyHandle::activate`]. *후속 plain user input 입력
//!   시 set 유지* — 다른 `/skill:` *진입 시* `apply_skill_tools_decision` 가
//!   적용 (FUG-92))
//! - `(behavior, handle)` 쌍 [`SkillPolicyBehavior::new`] — `QuitBehavior` 패턴 정합
//!
//! M5 — `None` (= deactivate) 상태에서는 *모든 tool 허용* (기존 동작 보존).
//! `Some(set)` 진입 시점부터 set 외 호출 차단. `Some(vec![])` (= 빈 set) 은 *모든
//! tool 차단 강한 격리*.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

use fug_kernel::{HookCtx, ToolCallView};
use fug_loop::chat::ChatBehavior;
use fug_types::{BlockReason, NoCustom};

/// skill turn 동안 *허용 tool name set* 강제. [`ChatBehavior::before_tool`] slot
/// 에서 set membership 검사 — `Some(set)` 진입 시 외 호출 차단, `None` 시 통과.
///
/// 외부 생성 자리 = [`SkillPolicyBehavior::new`] 만 (handle 동시 생성).
pub struct SkillPolicyBehavior {
    active: Arc<RwLock<Option<HashSet<String>>>>,
}

/// `SkillPolicyBehavior` 의 Application 측 핸들 — RunLoop 가 skill dispatch 시점
/// [`activate`] / [`deactivate`] 호출. `Clone` 가능 — Application 의 여러 경로
/// (run_slash_skill / 다른 `/skill:` 진입 dispatch 등) 가 동일 state 공유.
///
/// [`activate`]: SkillPolicyHandle::activate
/// [`deactivate`]: SkillPolicyHandle::deactivate
#[derive(Clone)]
pub struct SkillPolicyHandle {
    active: Arc<RwLock<Option<HashSet<String>>>>,
}

impl SkillPolicyBehavior {
    /// `(SkillPolicyBehavior, SkillPolicyHandle)` 쌍 생성 — `QuitBehavior::new`
    /// 패턴 정합. 초기 state = `None` (= 모든 tool 허용, 기존 동작 보존).
    #[must_use]
    pub fn new() -> (Self, SkillPolicyHandle) {
        let active = Arc::new(RwLock::new(None));
        (
            Self {
                active: active.clone(),
            },
            SkillPolicyHandle { active },
        )
    }
}

impl SkillPolicyHandle {
    /// skill 의 `tools:` 필드 진입 — *허용 set* 활성화. 후속 `before_tool`
    /// 호출 시 set 외 tool 은 `BlockReason::PolicyViolation` 차단.
    ///
    /// 빈 set (`HashSet::new()`) = *모든 tool 차단 강한 격리* (M4 정합 — skill
    /// frontmatter `tools: []` 의 의미).
    pub async fn activate(&self, allowed: HashSet<String>) {
        let mut guard = self.active.write().await;
        *guard = Some(allowed);
    }

    /// skill 종료 시 — *허용 set* 비활성화 (모든 tool 허용 복원). RunLoop 가
    /// 다른 `/skill:` *진입 시* *새 frontmatter `tools:` 부재* 면
    /// `apply_skill_tools_decision (None)` 분기 *자동* 호출 (FUG-92).
    pub async fn deactivate(&self) {
        let mut guard = self.active.write().await;
        *guard = None;
    }
}

#[async_trait]
impl ChatBehavior<NoCustom> for SkillPolicyBehavior {
    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        let guard = self.active.read().await;
        match guard.as_ref() {
            None => None,
            Some(allowed) => {
                if allowed.contains(call.tool_name) {
                    None
                } else {
                    Some(BlockReason::PolicyViolation)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn skill_policy_default_state_allows_all_tools() {
        // arrange — new() 직후 default state = None (모든 tool 허용).
        let (behavior, _handle) = SkillPolicyBehavior::new();
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — None = 통과 (M5 정합).
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_policy_activate_blocks_unlisted_tool() {
        // arrange — read 만 허용 set.
        let (behavior, handle) = SkillPolicyBehavior::new();
        let mut allowed = HashSet::new();
        allowed.insert("read".to_string());
        handle.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — PolicyViolation 즉시 차단.
        assert_eq!(Some(BlockReason::PolicyViolation), decision);
    }

    #[tokio::test]
    async fn skill_policy_activate_allows_listed_tool() {
        // arrange — read 만 허용 set + read 호출.
        let (behavior, handle) = SkillPolicyBehavior::new();
        let mut allowed = HashSet::new();
        allowed.insert("read".to_string());
        handle.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("read", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — set 멤버 → 통과.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_policy_deactivate_restores_default_allow() {
        // arrange — activate → deactivate → 임의 tool 호출.
        let (behavior, handle) = SkillPolicyBehavior::new();
        let mut allowed = HashSet::new();
        allowed.insert("read".to_string());
        handle.activate(allowed).await;
        handle.deactivate().await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — deactivate 후 모든 tool 허용 복원.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_policy_empty_set_blocks_all_tools() {
        // arrange — 빈 set 활성화 (M4 — `tools: []` 강한 격리).
        let (behavior, handle) = SkillPolicyBehavior::new();
        handle.activate(HashSet::new()).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("read", "{}");

        // act
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — set 멤버 0 → 모든 호출 차단.
        assert_eq!(Some(BlockReason::PolicyViolation), decision);
    }

    #[tokio::test]
    async fn skill_policy_handle_clone_shares_state() {
        // arrange — handle clone 후 한쪽에서 activate.
        let (behavior, handle1) = SkillPolicyBehavior::new();
        let handle2 = handle1.clone();
        let mut allowed = HashSet::new();
        allowed.insert("read".to_string());
        handle2.activate(allowed).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let call = ToolCallView::new("bash", "{}");

        // act — handle1 의 *동일 state* 가 behavior 에 반영되어야.
        drop(handle2);
        let decision = behavior.before_tool(&call, &ctx).await;

        // assert — Arc 공유 정합.
        assert_eq!(Some(BlockReason::PolicyViolation), decision);
        // handle1 도 동일 state 접근 가능.
        handle1.deactivate().await;
        let decision_after = behavior.before_tool(&call, &ctx).await;
        assert_eq!(None, decision_after);
    }
}
