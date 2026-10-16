use std::collections::HashMap;

use super::super::*;

pub(super) fn shared() -> (PromptChannel, Arc<RwLock<Option<SkillPermissions>>>) {
    (PromptChannel::new(), Arc::new(RwLock::new(None)))
}

/// `--yolo` / env / config.auto_allow 자리. variant alias.
pub(super) fn policy_allow_all() -> PermissionPolicy {
    PermissionPolicy::AllowAll
}

/// 기본 `Configured` (모든 sub-policy 빈) 자리 — prompt 진입.
pub(super) fn policy_default() -> PermissionPolicy {
    PermissionPolicy::default()
}

pub(super) fn policy_with_bash(allow: &[&str], deny: &[&str]) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy {
        bash: BashPolicy {
            allow: allow.iter().map(|s| (*s).to_string()).collect(),
            deny: deny.iter().map(|s| (*s).to_string()).collect(),
        },
        write: WritePolicy::default(),
        mcp: McpPolicy::default(),
    }))
}

pub(super) fn policy_with_write(scope: Vec<PathBuf>) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy {
        bash: BashPolicy::default(),
        write: WritePolicy { scope },
        mcp: McpPolicy::default(),
    }))
}

pub(super) fn policy_with_mcp(allow: &[&str], deny: &[&str]) -> PermissionPolicy {
    PermissionPolicy::Configured(Box::new(ConfiguredPolicy {
        bash: BashPolicy::default(),
        write: WritePolicy::default(),
        mcp: McpPolicy {
            allow: allow.iter().map(|s| (*s).to_string()).collect(),
            deny: deny.iter().map(|s| (*s).to_string()).collect(),
        },
    }))
}

pub(super) fn skill_perms_with(category: &str, rule: SkillPermissionRule) -> SkillPermissions {
    let mut entries = HashMap::new();
    entries.insert(category.to_string(), rule);
    SkillPermissions::new(entries)
}

/// `behavior` 의 `skill_perms` 와 *동일 Arc* 공유 handle — test 가 자기
/// 자리에서 activate/deactivate 흐름 회귀 가능.
pub(super) fn handle_sharing(
    state: &Arc<RwLock<Option<SkillPermissions>>>,
) -> SkillPermissionHandle {
    SkillPermissionHandle {
        active: state.clone(),
    }
}
