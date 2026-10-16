//! skill dispatch 시점 *세 handle* (skill_policy + skill_permission +
//! skill_output_limits) 의 activate / deactivate 결정 helper 묶음 (FUG-74).
//!
//! 자리 분리 — `RunLoop::dispatch_skill` 의 `DispatchOutcome::Compose` 분기 자리에서
//! 세 helper 가 *동일 패턴* (`Some(_)` → activate, `None` → deactivate) 으로 호출.
//! run.rs 의 800 줄 초과 자리 해소 (size-limits.md 정합).

use crate::app::chat::skill_output_limits::{OutputLimits, SkillOutputLimitsHandle};
use crate::app::chat::skill_policy::SkillPolicyHandle;
use crate::permission::{SkillPermissionHandle, SkillPermissions};

/// `dispatch_skill_compose::Compose { tools }` 결과 → `SkillPolicyHandle` 분기
/// 적용 (FUG-63). `Some(vec)` → `activate(set)`, `None` → `deactivate()`. RunLoop
/// 의 self 의존을 분리 — unit test 가능.
pub(crate) async fn apply_skill_tools_decision(
    handle: &SkillPolicyHandle,
    tools: Option<Vec<String>>,
) {
    match tools {
        Some(allowed) => handle.activate(allowed.into_iter().collect()).await,
        None => handle.deactivate().await,
    }
}

/// `dispatch_skill_compose::Compose { permissions }` 결과 → `SkillPermissionHandle`
/// 분기 적용 (FUG-67). `apply_skill_tools_decision` 패턴 정합.
///
/// - `Some(perms)` → `activate(perms)` — skill turn 동안 category 별 `Allow`
///   / `Deny` 명시 정책. `PermissionPromptBehavior::before_tool` 의 step 2
///   에서 우선 적용 (config 분기 / allow_list / prompt 우회).
/// - `None` → `deactivate()` — **config 정책 fallback** (FUG-67 design
///   intent). skill 작성자가 명시 override 안 한 자리 = chat-cli 의 기본
///   layered policy (config `[permission].bash` / `.write` / `.mcp` 매칭 →
///   `allow_list` (config `allow_tools` + 세션 안 `AllowAlways` 누적) →
///   user prompt) 그대로 적용. **`permissions:` 부재 ≠ 자동 allow** — 단
///   config 의 `auto_allow` / CLI `--yolo` / env `FUG_PERMISSION_AUTO_ALLOW=1`
///   자리는 step 1 분기로 적용 (FUG-67 우선순위).
///
/// FUG-97 회귀 가드: `app::chat::behavior::tests::before_tool_with_skill_active_
/// but_no_permissions_falls_through_to_prompt` 가 *`None` 분기 + 빈 config
/// → step 5 prompt 도달* 명제를 강제.
pub(crate) async fn apply_skill_permissions_decision(
    handle: &SkillPermissionHandle,
    permissions: Option<SkillPermissions>,
) {
    match permissions {
        Some(perms) => handle.activate(perms).await,
        None => handle.deactivate().await,
    }
}

/// `dispatch_skill_compose::Compose { output_limits }` 결과 → `SkillOutputLimitsHandle`
/// 분기 적용 (FUG-64). `apply_skill_tools_decision` / `apply_skill_permissions_decision`
/// 패턴 정합. `Some(limits)` → `activate(limits)`, `None` → `deactivate()`.
pub(crate) async fn apply_skill_output_limits_decision(
    handle: &SkillOutputLimitsHandle,
    output_limits: Option<OutputLimits>,
) {
    match output_limits {
        Some(limits) => handle.activate(limits).await,
        None => handle.deactivate().await,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::permission::{SkillPermissionRule, SkillPermissions};

    fn bash_deny_perms() -> SkillPermissions {
        let mut entries = HashMap::new();
        entries.insert("bash".to_string(), SkillPermissionRule::Deny);
        SkillPermissions::new(entries)
    }

    #[tokio::test]
    async fn apply_skill_permissions_decision_some_activates_state() {
        // arrange — handle new() 가 노출한 state Arc 를 test 가 직접 read.
        let (state, handle) = SkillPermissionHandle::new();
        let perms = bash_deny_perms();

        // act
        apply_skill_permissions_decision(&handle, Some(perms.clone())).await;

        // assert — state = Some(perms).
        let guard = state.read().await;
        assert_eq!(Some(&perms), guard.as_ref());
    }

    #[tokio::test]
    async fn apply_skill_permissions_decision_none_deactivates_state() {
        // arrange — 먼저 activate 후 deactivate 분기.
        let (state, handle) = SkillPermissionHandle::new();
        apply_skill_permissions_decision(&handle, Some(bash_deny_perms())).await;

        // act — None 분기 진입.
        apply_skill_permissions_decision(&handle, None).await;

        // assert — state = None.
        let guard = state.read().await;
        assert_eq!(None, guard.as_ref());
    }

    #[tokio::test]
    async fn skill_permission_state_persists_without_explicit_change() {
        // arrange — FUG-92 invariant 명제: activate 후 *외부에서 deactivate 호출
        // 없음* 이면 state 가 `Some` 으로 유지된다. RunLoop 의 `StartTurn` 분기
        // 에서 별도 deactivate 호출 *없음* (FUG-92 정합) — 누군가 미래에 그 분기
        // 에 deactivate 를 재추가하면 회귀. 본 test 는 *handle 자체의 sticky 동작*
        // 명제만 박는다 (RunLoop 회귀 직접 catch 부재 — 코드 review + manual
        // e2e 위임).
        let (state, handle) = SkillPermissionHandle::new();
        let perms = bash_deny_perms();
        apply_skill_permissions_decision(&handle, Some(perms.clone())).await;

        // act — 별도 호출 0. handle drop 없음 (test scope 유지).
        // (현 RunLoop 의 plain user input 분기 동작 정합)

        // assert — state 여전히 Some.
        let guard = state.read().await;
        assert_eq!(Some(&perms), guard.as_ref());
    }
}
