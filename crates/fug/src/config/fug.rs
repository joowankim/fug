//! `FugConfig` — `fug.toml` 통합 schema 의 typed view + load + resolve (FUG-144).
//!
//! PR3 — 두 config 파일(`chat-cli.toml` / `task-cli.toml`)을 `fug.toml` 1개로 통합.
//!
//! schema:
//! ```toml
//! # top-level 평면 — 공통 5키 (chat·task 양쪽 default, D14)
//! model = "claude-opus-4-7"
//! system_prompt = "..."
//! max_turns = 50
//! max_tokens = 4096
//! sessions_dir = "~/.local/share/fug/sessions"
//!
//! [chat]                       # chat 전용 + 공통키 override (D16)
//! model = "claude-sonnet-4-6"
//! [chat.permission]
//! auto_allow = false
//! [chat.compaction]
//! enabled = false
//!
//! [task]                       # task 전용 + 공통키 override
//! max_duration = 300
//! [task.permission]            # task 의 tool 호출 정책 (headless: prompt 없음)
//! unmatched = "deny"
//! ```
//!
//! 우선순위(D16): `CLI > [chat]/[task] > top-level > default`. 본 모듈은
//! `[chat]/[task] > top-level` 머지(resolve)까지 책임 — `AppConfig`/`TaskConfig`
//! (*effective* 뷰)를 산출하고, `CLI > resolved > default` 는 `app::shared::pick`.
//!
//! MCP server 정의는 본 schema 가 아니라 `.mcp.json`(Claude Code/Cursor 호환,
//! FUG-65) — 두 subcommand 가 동일 파일을 공유하므로 D15(top-level 공유) 충족.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::chat::{AppConfig, CompactionSection, PermissionSection};
use crate::config::task::{TaskConfig, TaskPermissionSection};
use crate::error::{AppError, Result};

/// top-level / `[chat]` / `[task]` 가 공유하는 공통 5키. `#[serde(flatten)]` 로
/// 각 자리에 합성 — top-level 은 평면, section 은 override.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommonKeys {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub max_turns: Option<u32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub sessions_dir: Option<PathBuf>,
}

/// `fug.toml` 전체 — top-level 공통키 + `[chat]` / `[task]` section.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FugConfig {
    /// top-level 평면 공통키 (chat·task 양쪽 default).
    #[serde(flatten)]
    pub common: CommonKeys,
    /// `[chat]` section — 공통키 override + chat 전용(permission / compaction).
    #[serde(default)]
    pub chat: ChatSection,
    /// `[task]` section — 공통키 override + task 전용(max_duration).
    #[serde(default)]
    pub task: TaskSection,
}

/// `[chat]` section.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChatSection {
    #[serde(flatten)]
    pub common: CommonKeys,
    #[serde(default)]
    pub permission: PermissionSection,
    #[serde(default)]
    pub compaction: CompactionSection,
}

/// `[task]` section.
#[derive(Debug, Deserialize, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskSection {
    #[serde(flatten)]
    pub common: CommonKeys,
    /// 외부 timeout (초) — task 전용 (top-level 부재).
    #[serde(default)]
    pub max_duration: Option<u64>,
    /// `[task.permission]` — task 모드 tool 호출 정책.
    #[serde(default)]
    pub permission: TaskPermissionSection,
}

impl FugConfig {
    /// TOML 문자열을 `FugConfig` 로 deserialize.
    ///
    /// # Errors
    ///
    /// `AppError::Config` — toml parse 실패. 원본 에러 메시지가 inner.
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| AppError::Config(e.to_string()))
    }

    /// config 파일 로드 + parse. 우선순위:
    ///
    /// - `Some(p)` (CLI `--config <p>`): *명시 입력* — `read_to_string(p)` 실패
    ///   = fatal (NotFound 포함). parse 실패 = fatal.
    /// - `None`: default path (`config_local_dir()/fug/fug.toml`) 시도 — 부재 시
    ///   silent default(+ 구 config 파일 발견 시 deprecation warning). parse 실패 fatal.
    ///
    /// # Errors
    ///
    /// - `AppError::Io` — 명시 path read 실패 또는 default path 의 *non-NotFound* I/O.
    /// - `AppError::Config` — TOML parse 실패.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        match path {
            Some(p) => {
                let text = std::fs::read_to_string(p)?;
                Self::from_toml(&text)
            }
            None => {
                let Some(p) = default_config_path() else {
                    return Ok(Self::default());
                };
                match std::fs::read_to_string(&p) {
                    Ok(text) => Self::from_toml(&text),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        warn_deprecated_config_if_present();
                        Ok(Self::default())
                    }
                    Err(e) => Err(e.into()),
                }
            }
        }
    }

    /// `[chat] > top-level > (None)` 머지로 chat 의 *effective* `AppConfig` 산출.
    /// `CLI > resolved > default` 의 CLI/default 는 `app::shared::pick` 자리.
    pub fn resolve_chat(self) -> AppConfig {
        let FugConfig { common, chat, .. } = self;
        let ChatSection {
            common: section,
            permission,
            compaction,
        } = chat;
        let mut cfg = AppConfig::default();
        cfg.default.model = section.model.or(common.model);
        cfg.default.system_prompt = section.system_prompt.or(common.system_prompt);
        cfg.default.max_turns = section.max_turns.or(common.max_turns);
        cfg.default.max_tokens = section.max_tokens.or(common.max_tokens);
        cfg.default.sessions_dir = section.sessions_dir.or(common.sessions_dir);
        cfg.permission = permission;
        cfg.compaction = compaction;
        cfg
    }

    /// `[task] > top-level > (None)` 머지로 task 의 *effective* `TaskConfig` 산출.
    pub fn resolve_task(self) -> TaskConfig {
        let FugConfig { common, task, .. } = self;
        let TaskSection {
            common: section,
            max_duration,
            permission,
        } = task;
        let mut cfg = TaskConfig::default();
        cfg.default.model = section.model.or(common.model);
        cfg.default.system_prompt = section.system_prompt.or(common.system_prompt);
        cfg.default.max_turns = section.max_turns.or(common.max_turns);
        cfg.default.max_tokens = section.max_tokens.or(common.max_tokens);
        cfg.default.sessions_dir = section.sessions_dir.or(common.sessions_dir);
        cfg.default.max_duration = max_duration;
        cfg.permission = permission;
        cfg
    }
}

/// `config_local_dir() / fug / fug.toml` — 일부 환경에서 None.
fn default_config_path() -> Option<PathBuf> {
    dirs::config_local_dir().map(|d| d.join("fug").join("fug.toml"))
}

/// fug.toml 부재 시 구 `chat-cli.toml` / `task-cli.toml` 가 같은 디렉토리에 남아
/// 있으면 stderr 에 1회 deprecation 안내 (D17 — 자동 마이그레이션 부재, 경고만).
fn warn_deprecated_config_if_present() {
    let Some(dir) = dirs::config_local_dir().map(|d| d.join("fug")) else {
        return;
    };
    for legacy in ["chat-cli.toml", "task-cli.toml"] {
        if dir.join(legacy).exists() {
            eprintln!(
                "warn: 구 config `{legacy}` 발견 — fug.toml 로 통합됐습니다. \
                 공통 키는 top-level, chat 전용은 [chat], task 전용은 [task] section \
                 으로 옮기세요 (자동 마이그레이션 부재)."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_toml_empty_yields_default() {
        // arrange + act
        let config = FugConfig::from_toml("").expect("empty TOML parses OK");

        // assert
        assert_eq!(FugConfig::default(), config);
    }

    #[test]
    fn top_level_common_keys_flatten() {
        // D14 — top-level 평면 공통키.
        let text = r#"
            model = "claude-opus-4-7"
            max_turns = 50
            max_tokens = 4096
        "#;

        // act
        let config = FugConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(Some("claude-opus-4-7"), config.common.model.as_deref());
        assert_eq!(Some(50), config.common.max_turns);
        assert_eq!(Some(4096), config.common.max_tokens);
    }

    #[test]
    fn chat_section_overrides_and_specifics_parse() {
        // [chat] override + chat 전용 permission/compaction.
        let text = r#"
            model = "claude-opus-4-7"

            [chat]
            model = "claude-sonnet-4-6"

            [chat.permission]
            auto_allow = true

            [chat.compaction]
            enabled = true
            keep_last = 20
        "#;

        // act
        let config = FugConfig::from_toml(text).expect("parse OK");

        // assert — section override + 전용 section.
        assert_eq!(Some("claude-sonnet-4-6"), config.chat.common.model.as_deref());
        assert!(config.chat.permission.auto_allow);
        assert!(config.chat.compaction.enabled);
        assert_eq!(Some(20), config.chat.compaction.keep_last);
    }

    #[test]
    fn task_section_max_duration_parses() {
        let text = r#"
            [task]
            model = "claude-haiku-4-5-20251001"
            max_duration = 300
        "#;

        // act
        let config = FugConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(
            config.task.common.model.as_deref(),
            Some("claude-haiku-4-5-20251001")
        );
        assert_eq!(Some(300), config.task.max_duration);
    }

    #[test]
    fn chat_permission_bash_write_mcp_subsections_parse() {
        // FUG-67 sub-section 이 [chat.permission.*] 자리로 이전 — 파싱 회귀.
        let text = r#"
            [chat.permission.bash]
            allow = ["git", "ls"]
            deny = ["rm"]

            [chat.permission.write]
            scope = ["./src"]

            [chat.permission.mcp]
            allow = ["read_file"]
            deny = ["delete_file"]
        "#;

        // act
        let config = FugConfig::from_toml(text).expect("parse OK");

        // assert
        assert_eq!(vec!["git".to_string(), "ls".to_string()], config.chat.permission.bash.allow);
        assert_eq!(vec!["rm".to_string()], config.chat.permission.bash.deny);
        assert_eq!(vec![PathBuf::from("./src")], config.chat.permission.write.scope);
        assert_eq!(vec!["read_file".to_string()], config.chat.permission.mcp.allow);
        assert_eq!(vec!["delete_file".to_string()], config.chat.permission.mcp.deny);
    }

    // ─── resolve 우선순위 ([chat]/[task] > top-level) ──────────────────

    #[test]
    fn resolve_chat_section_overrides_top_level() {
        // D16 — [chat] model 이 top-level 보다 우선 (chat 한정).
        let config = FugConfig::from_toml(
            r#"
            model = "top-model"
            [chat]
            model = "chat-model"
        "#,
        )
        .expect("parse OK");

        // act
        let app = config.resolve_chat();

        // assert
        assert_eq!(Some("chat-model"), app.default.model.as_deref());
    }

    #[test]
    fn resolve_chat_falls_back_to_top_level_when_section_absent() {
        // [chat] 에 키 부재 → top-level 적용.
        let config = FugConfig::from_toml(
            r#"
            model = "top-model"
            max_tokens = 8192
        "#,
        )
        .expect("parse OK");

        // act
        let app = config.resolve_chat();

        // assert
        assert_eq!(Some("top-model"), app.default.model.as_deref());
        assert_eq!(Some(8192), app.default.max_tokens);
    }

    #[test]
    fn resolve_chat_maps_permission_and_compaction() {
        // R2 — chat 전용 section 이 AppConfig 에 정확 매핑.
        let config = FugConfig::from_toml(
            r#"
            [chat.permission]
            auto_allow = true
            allow_tools = ["echo"]
            [chat.compaction]
            enabled = true
            keep_last = 15
        "#,
        )
        .expect("parse OK");

        // act
        let app = config.resolve_chat();

        // assert
        assert!(app.permission.auto_allow);
        assert_eq!(vec!["echo".to_string()], app.permission.allow_tools);
        assert!(app.compaction.enabled);
        assert_eq!(Some(15), app.compaction.keep_last);
    }

    #[test]
    fn resolve_task_section_overrides_top_level_and_keeps_max_duration() {
        // D16 — [task] override + task 전용 max_duration.
        let config = FugConfig::from_toml(
            r#"
            model = "top-model"
            [task]
            model = "task-model"
            max_duration = 120
        "#,
        )
        .expect("parse OK");

        // act
        let task = config.resolve_task();

        // assert
        assert_eq!(Some("task-model"), task.default.model.as_deref());
        assert_eq!(Some(120), task.default.max_duration);
    }

    #[test]
    fn resolve_task_falls_back_to_top_level() {
        let config = FugConfig::from_toml(
            r#"
            model = "top-model"
            sessions_dir = "/tmp/s"
        "#,
        )
        .expect("parse OK");

        // act
        let task = config.resolve_task();

        // assert
        assert_eq!(Some("top-model"), task.default.model.as_deref());
        assert_eq!(Some(PathBuf::from("/tmp/s")), task.default.sessions_dir);
        assert!(task.default.max_duration.is_none());
    }

    #[test]
    fn from_toml_invalid_syntax_returns_config_error() {
        let result = FugConfig::from_toml("this is not = valid = toml ===");
        assert!(matches!(result, Err(AppError::Config(_))));
    }

    #[test]
    fn load_explicit_path_reads_fug_toml() {
        // --config <p> 명시 path parse (R: 명시 입력).
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("fug.toml");
        std::fs::write(&path, "model = \"explicit\"\n").expect("write OK");

        // act
        let config = FugConfig::load(Some(&path)).expect("load OK");

        // assert
        assert_eq!(Some("explicit"), config.common.model.as_deref());
    }

    #[test]
    fn load_explicit_missing_path_is_fatal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let absent = tmp.path().join("nope.toml");

        // act + assert — 명시 path NotFound = fatal Io.
        assert!(matches!(FugConfig::load(Some(&absent)), Err(AppError::Io(_))));
    }
}
