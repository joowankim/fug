//! `AppConfig` — config TOML 의 typed view + load orchestration.
//!
//! 우선순위: **CLI > config > 코드 default**. config 부재 (default path) 시
//! silent fallback. *명시 path* (`--config <path>`) 부재 시 fatal — 사용자
//! 의도 명시.
//!
//! schema (3 section):
//!
//! ```toml
//! [default]
//! model = "claude-opus-4-7"
//! system_prompt = "..."
//! max_turns = 50
//! sessions_dir = "~/.local/share/fug/sessions"
//!
//! [permission]
//! auto_allow = false
//! allow_tools = ["echo"]
//!
//! [compaction]
//! enabled = false
//! keep_last = 10
//! ```

use std::path::PathBuf;

use serde::Deserialize;

use crate::error::{AppError, Result};

/// fug chat subcommand 의 config TOML typed view. 모든 section 은
/// `#[serde(default)]` — 부재 section 은 `Default` impl 결과.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AppConfig {
    /// `[default]` section — model / system_prompt / max_turns / sessions_dir.
    #[serde(default)]
    pub default: DefaultSection,
    /// `[permission]` section — auto_allow / allow_tools.
    #[serde(default)]
    pub permission: PermissionSection,
    /// `[compaction]` section — enabled / keep_last.
    #[serde(default)]
    pub compaction: CompactionSection,
}

/// `[default]` section 의 fields. 모두 `Option<T>` — CLI 가 override 결정.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DefaultSection {
    /// 모델 이름 — CLI `--model` 이 우선.
    #[serde(default)]
    pub model: Option<String>,
    /// system prompt — CLI `--system-prompt` 가 우선.
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// 최대 turn 수 — CLI `--max-turns` 가 우선.
    #[serde(default)]
    pub max_turns: Option<u32>,
    /// LLM provider `max_tokens` cap (FUG-51) — CLI `--max-tokens` 가 우선,
    /// 둘 다 부재 시 `cli::DEFAULT_MAX_TOKENS` fallback.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// session 디렉토리 — CLI `--sessions-dir` 가 우선.
    #[serde(default)]
    pub sessions_dir: Option<PathBuf>,
}

/// `[permission]` section. `before_tool` slot 동작 정책.
///
/// FUG-67 진화 — 3 sub-section (`bash` / `write` / `mcp`) 합류. 기존 top-level
/// `auto_allow` / `allow_tools` 두 field 는 backwards-compat 그대로 보존.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PermissionSection {
    /// 모든 tool 호출 자동 허용 — prompt 0. env `FUG_PERMISSION_AUTO_ALLOW=1`
    /// 와 CLI `--yolo` 와 OR 합성 (FUG-67). 어느 하나라도 true 면 모든 정책 우회.
    #[serde(default)]
    pub auto_allow: bool,
    /// 항상 허용 tool 이름 (prompt 0). `auto_allow = false` + 이 리스트는
    /// 부분 허용.
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// `[permission.bash]` — `bash` tool 의 first-token 매칭 정책 (FUG-67 D1).
    #[serde(default)]
    pub bash: BashPermission,
    /// `[permission.write]` — `write` / `edit` tool 의 path scope 정책 (FUG-67 D2).
    #[serde(default)]
    pub write: WritePermission,
    /// `[permission.mcp]` — MCP tool name 직접 매칭 정책 (FUG-67 D8).
    #[serde(default)]
    pub mcp: McpPermission,
}

/// `bash` tool 의 first-token allow/deny — `command` 인자의 첫 whitespace-split
/// 토큰을 두 list 와 비교 (FUG-67 D1 정합 first-token exact match).
///
/// deny 우선 — 동일 token 이 양쪽에 있으면 deny.
#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone)]
#[non_exhaustive]
pub struct BashPermission {
    /// 자동 허용 first-token list. 예: `["git", "ls", "cargo"]`.
    #[serde(default)]
    pub allow: Vec<String>,
    /// 자동 거부 first-token list. 예: `["rm", "sudo"]`. deny 우선.
    #[serde(default)]
    pub deny: Vec<String>,
}

/// `write` / `edit` tool 의 path scope — `path` 인자가 list 안 어떤 prefix 와도
/// 매치되어야 자동 허용 (FUG-67 D2 정합 cwd-relative + canonicalize).
///
/// scope 부재 (`vec![]`) → fall-through (기존 동작 보존). scope 활성 + 미매치 →
/// 자동 거부 (의도적 보호선).
#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone)]
#[non_exhaustive]
pub struct WritePermission {
    /// 자동 허용 path prefix list. setup 시점에 canonicalize.
    #[serde(default)]
    pub scope: Vec<PathBuf>,
}

/// MCP (= non-builtin) tool 의 name 직접 allow/deny — tool name 그대로 매칭
/// (FUG-67 D8 (A) 정합).
///
/// 동일 name 이 양쪽에 있으면 deny 우선 (보안 보수).
#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone)]
#[non_exhaustive]
pub struct McpPermission {
    /// 자동 허용 tool name list.
    #[serde(default)]
    pub allow: Vec<String>,
    /// 자동 거부 tool name list. deny 우선.
    #[serde(default)]
    pub deny: Vec<String>,
}

/// `[compaction]` section. η-2c `CompactingBehavior` 활성화.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompactionSection {
    /// 활성화 시 `IdleChatBuilder.behavior(CompactingBehavior { keep_last })`
    /// — `IdleChat` 빌더 시점 결정 (runtime toggle 부재, § 디자인 결정 § 10).
    #[serde(default)]
    pub enabled: bool,
    /// `CompactingBehavior::keep_last`. 부재 시 *호출측 default* (예: 10).
    #[serde(default)]
    pub keep_last: Option<usize>,
}

impl AppConfig {
    /// TOML 문자열을 `AppConfig` 로 deserialize.
    ///
    /// # Errors
    ///
    /// `AppError::Config` — toml parse 실패. 원본 에러 메시지가 inner.
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| AppError::Config(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_toml_empty_yields_default() {
        // arrange + act
        let config = AppConfig::from_toml("").expect("empty TOML parses OK");

        // assert
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn from_toml_default_section_populates_model_and_max_turns() {
        // arrange
        let text = r#"
            [default]
            model = "claude-sonnet-4-6"
            max_turns = 30
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(config.default.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(config.default.max_turns, Some(30));
        assert!(config.default.system_prompt.is_none());
        assert!(config.default.sessions_dir.is_none());
        assert!(config.default.max_tokens.is_none());
    }

    #[test]
    fn from_toml_default_section_populates_max_tokens() {
        // FUG-51 — `[default].max_tokens` field 회귀.
        let text = r#"
            [default]
            max_tokens = 2048
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(Some(2048), config.default.max_tokens);
    }

    #[test]
    fn from_toml_permission_section_with_allow_list() {
        // arrange
        let text = r#"
            [permission]
            auto_allow = false
            allow_tools = ["echo", "read_file"]
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert!(!config.permission.auto_allow);
        assert_eq!(
            config.permission.allow_tools,
            vec!["echo".to_string(), "read_file".to_string()]
        );
    }

    #[test]
    fn from_toml_compaction_section() {
        // arrange
        let text = r#"
            [compaction]
            enabled = true
            keep_last = 20
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert!(config.compaction.enabled);
        assert_eq!(config.compaction.keep_last, Some(20));
    }

    #[test]
    fn from_toml_full_schema() {
        // arrange
        let text = r#"
            [default]
            model = "claude-opus-4-7"
            system_prompt = "Be concise."
            max_turns = 50

            [permission]
            auto_allow = true

            [compaction]
            enabled = false
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(config.default.model.as_deref(), Some("claude-opus-4-7"));
        assert_eq!(config.default.system_prompt.as_deref(), Some("Be concise."));
        assert_eq!(config.default.max_turns, Some(50));
        assert!(config.permission.auto_allow);
        assert!(!config.compaction.enabled);
    }

    #[test]
    fn from_toml_permission_bash_allow_deny_section() {
        // FUG-67 — `[permission.bash]` sub-section 정합. 기존 top-level
        // `auto_allow` / `allow_tools` 와 함께 합성 자리.
        let text = r#"
            [permission]
            auto_allow = false

            [permission.bash]
            allow = ["git", "ls"]
            deny = ["rm", "sudo"]
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert — bash sub-section 의 두 field 정합.
        assert_eq!(
            vec!["git".to_string(), "ls".to_string()],
            config.permission.bash.allow,
        );
        assert_eq!(
            vec!["rm".to_string(), "sudo".to_string()],
            config.permission.bash.deny,
        );
    }

    #[test]
    fn from_toml_permission_write_scope_section() {
        // FUG-67 — `[permission.write]` sub-section 의 `scope: Vec<PathBuf>`.
        let text = r#"
            [permission.write]
            scope = ["./src", "./tests"]
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert — PathBuf 직렬화 정합.
        assert_eq!(
            vec![PathBuf::from("./src"), PathBuf::from("./tests")],
            config.permission.write.scope,
        );
    }

    #[test]
    fn from_toml_permission_mcp_allow_deny_section() {
        // FUG-67 — `[permission.mcp]` sub-section 의 allow / deny — MCP tool
        // name 직접 매칭 자리 (D8 (A) 정합).
        let text = r#"
            [permission.mcp]
            allow = ["read_file", "list_directory"]
            deny = ["delete_file"]
        "#;

        // act
        let config = AppConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(
            vec!["read_file".to_string(), "list_directory".to_string()],
            config.permission.mcp.allow,
        );
        assert_eq!(
            vec!["delete_file".to_string()],
            config.permission.mcp.deny,
        );
    }

    #[test]
    fn from_toml_invalid_syntax_returns_config_error() {
        // arrange — non-TOML.
        let text = "this is not = valid = toml ===";

        // act
        let result = AppConfig::from_toml(text);

        // assert
        assert!(matches!(result, Err(AppError::Config(_))));
    }

    #[test]
    fn from_toml_wrong_type_returns_config_error() {
        // arrange — max_turns 는 u32 인데 string.
        let text = r#"
            [default]
            max_turns = "not a number"
        "#;

        // act
        let result = AppConfig::from_toml(text);

        // assert
        assert!(matches!(result, Err(AppError::Config(_))));
    }
}
