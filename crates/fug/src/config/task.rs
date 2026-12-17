//! `TaskConfig` — fug 의 task subcommand config TOML typed view.
//!
//! `config/chat.rs` 의 `AppConfig` 와 *동일 shape* — `[default]`
//! section 만 보유 (permission / compaction 부재 — D5 의 chat 대비 부재 자리).
//! PR 3 (FUG-144) 에서 `fug.toml` 단일 schema 로 통합.
//!
//! 우선순위: **CLI > config > 코드 default**. config 부재 (default path) 시
//! silent fallback. *명시 path* (`--config <path>`) 부재 시 fatal (사용자 의도
//! 명시).
//!
//! # Schema
//!
//! ```toml
//! [default]
//! model = "claude-opus-4-7"
//! system_prompt = "..."
//! max_turns = 50
//! max_duration = 300
//! sessions_dir = "~/.local/share/fug/sessions"
//! ```

use std::path::PathBuf;

use serde::Deserialize;

use crate::config::chat::{BashPermission, McpPermission, WritePermission};
use crate::error::{AppError, Result};

/// fug task subcommand 의 config TOML typed view. `[default]` section 만 보유.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskConfig {
    /// `[default]` section — model / system_prompt / max_turns / max_duration /
    /// sessions_dir.
    #[serde(default)]
    pub default: DefaultSection,
    /// `[permission]` — task 모드의 tool 호출 정책. 사람에게 묻는 자리가 없어
    /// 정책에 걸리지 않은 호출은 `unmatched` 로 정한다.
    #[serde(default)]
    pub permission: TaskPermissionSection,
}

/// task 모드의 tool 호출 정책. chat 의 `[chat.permission]` 과 같은 `bash` / `write`
/// / `mcp` 자리를 쓰고, prompt 대신 `unmatched` 가 나머지를 정한다.
///
/// ```toml
/// [task.permission]
/// unmatched = "deny"            # 정책에 안 걸린 호출: "allow"(기본) / "deny"
/// allow_tools = ["read"]        # tool 이름으로 허용
/// [task.permission.bash]
/// allow = ["ls", "cat"]
/// deny = ["rm"]
/// [task.permission.write]
/// scope = ["/work"]
/// ```
#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone)]
#[non_exhaustive]
pub struct TaskPermissionSection {
    /// 정책에 걸리지 않은 호출의 처리. 기본 `allow`(이 설정이 없던 때와 같은 동작).
    #[serde(default)]
    pub unmatched: Unmatched,
    /// 항상 허용할 tool 이름. category 정책의 deny 가 먼저다.
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// `bash` 의 첫 낱말(first-token) allow / deny.
    #[serde(default)]
    pub bash: BashPermission,
    /// `write` / `edit` 의 path scope.
    #[serde(default)]
    pub write: WritePermission,
    /// MCP tool 이름 allow / deny.
    #[serde(default)]
    pub mcp: McpPermission,
}

/// 정책에 걸리지 않은 호출의 처리.
#[derive(Debug, Deserialize, Default, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Unmatched {
    /// 허용 — 기본값. 설정이 없던 때의 동작.
    #[default]
    Allow,
    /// 거부 — 허용 목록(allowlist) 방식.
    Deny,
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
    /// 외부 timeout (초) — CLI `--max-duration` 가 우선.
    #[serde(default)]
    pub max_duration: Option<u64>,
    /// session 디렉토리 — CLI `--sessions-dir` 가 우선.
    #[serde(default)]
    pub sessions_dir: Option<PathBuf>,
}

impl TaskConfig {
    /// TOML 문자열을 `TaskConfig` 로 deserialize.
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
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn from_toml_empty_yields_default() {
        // arrange + act
        let actual = TaskConfig::from_toml("").expect("empty TOML parses OK");

        // assert
        assert_eq!(TaskConfig::default(), actual);
    }

    #[rstest]
    fn from_toml_default_section_populates_model_and_max_turns_and_duration() {
        // arrange
        let text = r#"
            [default]
            model = "claude-sonnet-4-6"
            max_turns = 30
            max_duration = 300
        "#;

        // act
        let actual = TaskConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(Some("claude-sonnet-4-6"), actual.default.model.as_deref());
        assert_eq!(Some(30), actual.default.max_turns);
        assert_eq!(Some(300), actual.default.max_duration);
        assert!(actual.default.system_prompt.is_none());
        assert!(actual.default.sessions_dir.is_none());
        assert!(actual.default.max_tokens.is_none());
    }

    #[rstest]
    fn from_toml_default_section_populates_max_tokens() {
        // FUG-51 — `[default].max_tokens` field 회귀.
        let text = r#"
            [default]
            max_tokens = 2048
        "#;

        // act
        let actual = TaskConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(Some(2048), actual.default.max_tokens);
    }

    #[rstest]
    fn from_toml_full_default_section() {
        // arrange
        let text = r#"
            [default]
            model = "claude-opus-4-7"
            system_prompt = "Be concise."
            max_turns = 50
            max_duration = 600
            sessions_dir = "/var/lib/fug/sessions"
        "#;

        // act
        let actual = TaskConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(Some("claude-opus-4-7"), actual.default.model.as_deref());
        assert_eq!(Some("Be concise."), actual.default.system_prompt.as_deref());
        assert_eq!(Some(50), actual.default.max_turns);
        assert_eq!(Some(600), actual.default.max_duration);
        assert_eq!(
            Some(PathBuf::from("/var/lib/fug/sessions")),
            actual.default.sessions_dir,
        );
    }

    #[rstest]
    fn from_toml_invalid_syntax_returns_config_error() {
        // arrange — non-TOML.
        let text = "this is not = valid = toml ===";

        // act
        let result = TaskConfig::from_toml(text);

        // assert
        assert!(matches!(result, Err(AppError::Config(_))));
    }

    #[rstest]
    fn from_toml_wrong_type_returns_config_error() {
        // arrange — max_turns 는 u32 인데 string.
        let text = r#"
            [default]
            max_turns = "not a number"
        "#;

        // act
        let result = TaskConfig::from_toml(text);

        // assert
        assert!(matches!(result, Err(AppError::Config(_))));
    }
}
