//! task 모드의 tool 호출 정책 — `[task.permission]` 을 [`ToolGate`] 로 만든다.
//!
//! chat 은 정책에 걸리지 않은 호출을 사람에게 묻지만(prompt), task 는 headless 라
//! 물을 사람이 없다. 그래서 결정 순서는:
//!
//! 1. category 정책(`bash` first-token / `write` path scope / `mcp` name) —
//!    chat 과 같은 [`ConfiguredPolicy::decide`]. deny 가 allow 보다 먼저.
//! 2. `allow_tools` 의 tool 이름 → 허용.
//! 3. `unmatched` (`allow` 기본 / `deny`).
//!
//! 막은 호출은 stderr 에 한 줄 남긴다(`[task] blocked ...`). kernel 은 막힌 호출을
//! 오류 도구 결과로 LLM 에 돌려주므로 실행은 이어진다.

use fug_kernel::ToolCallView;
use fug_loop::task::ToolGate;
use fug_types::BlockReason;

use crate::config::task::{TaskPermissionSection, Unmatched};
use crate::permission::{ConfiguredPolicy, MatchDecision};

/// stderr 에 남길 args 의 최대 글자 수.
const LOG_ARGS_MAX_CHARS: usize = 200;

/// `[task.permission]` 의 frozen view.
pub(crate) struct TaskPermissionGate {
    policy: ConfiguredPolicy,
    allow_tools: Vec<String>,
    unmatched: Unmatched,
}

impl TaskPermissionGate {
    pub(crate) fn from_section(section: &TaskPermissionSection) -> Self {
        Self {
            policy: ConfiguredPolicy::from_sections(&section.bash, &section.write, &section.mcp),
            allow_tools: section.allow_tools.clone(),
            unmatched: section.unmatched,
        }
    }

    /// 로그 없이 결정만 — 단위 테스트 자리.
    fn decide(&self, call: &ToolCallView<'_>) -> Option<BlockReason> {
        match self.policy.decide(call.tool_name, call.args_json) {
            Some(MatchDecision::Allow) => return None,
            Some(MatchDecision::Deny) => return Some(BlockReason::PolicyViolation),
            None => {}
        }
        if self.allow_tools.iter().any(|t| t == call.tool_name) {
            return None;
        }
        match self.unmatched {
            Unmatched::Allow => None,
            Unmatched::Deny => Some(BlockReason::PolicyViolation),
        }
    }
}

impl ToolGate for TaskPermissionGate {
    fn check(&self, call: &ToolCallView<'_>) -> Option<BlockReason> {
        let decision = self.decide(call);
        if let Some(reason) = &decision {
            let args: String = call.args_json.chars().take(LOG_ARGS_MAX_CHARS).collect();
            eprintln!(
                "[task] blocked tool call: {} {} — {}",
                call.tool_name,
                args,
                reason.as_kind()
            );
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use crate::config::TaskConfig;

    use super::*;

    fn gate(toml: &str) -> TaskPermissionGate {
        let cfg: TaskConfig = toml::from_str(toml).expect("toml");
        TaskPermissionGate::from_section(&cfg.permission)
    }

    fn bash(cmd: &str) -> String {
        serde_json::json!({ "command": cmd }).to_string()
    }

    #[test]
    fn empty_section_allows_everything() {
        let g = gate("");
        let args = bash("rm -rf /");
        assert_eq!(None, g.decide(&ToolCallView::new("bash", &args)));
    }

    #[test]
    fn unmatched_deny_blocks_calls_outside_policy() {
        let g = gate(
            r#"
            [permission]
            unmatched = "deny"
            allow_tools = ["read"]
            [permission.bash]
            allow = ["ls"]
            "#,
        );
        let ls = bash("ls -la");
        let curl = bash("curl https://example.com");
        let read = r#"{"path":"a.txt"}"#;
        assert_eq!(None, g.decide(&ToolCallView::new("bash", &ls)));
        assert_eq!(None, g.decide(&ToolCallView::new("read", read)));
        assert_eq!(
            Some(BlockReason::PolicyViolation),
            g.decide(&ToolCallView::new("bash", &curl))
        );
        assert_eq!(
            Some(BlockReason::PolicyViolation),
            g.decide(&ToolCallView::new("some_mcp_tool", "{}"))
        );
    }

    #[test]
    fn deny_wins_over_allow_tools_and_unmatched_allow() {
        let g = gate(
            r#"
            [permission]
            allow_tools = ["bash"]
            [permission.bash]
            deny = ["rm"]
            "#,
        );
        let rm = bash("rm -rf /work");
        assert_eq!(
            Some(BlockReason::PolicyViolation),
            g.decide(&ToolCallView::new("bash", &rm))
        );
    }

    #[test]
    fn write_scope_blocks_paths_outside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let scope = dir.path().to_string_lossy().to_string();
        let g = gate(&format!("[permission.write]\nscope = [{scope:?}]\n"));
        let inside = serde_json::json!({"path": dir.path().join("a.txt"), "content": "x"}).to_string();
        let outside = serde_json::json!({"path": "/etc/escaped", "content": "x"}).to_string();
        assert_eq!(None, g.decide(&ToolCallView::new("write", &inside)));
        assert_eq!(
            Some(BlockReason::PolicyViolation),
            g.decide(&ToolCallView::new("write", &outside))
        );
    }
}
