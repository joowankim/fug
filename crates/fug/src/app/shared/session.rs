//! Session 파일 디렉토리 resolve + `SessionId` 생성 (chat·task 공유, FUG-143 D23).
//!
//! 우선순위: CLI `--sessions-dir` > config `[default].sessions_dir` >
//! `dirs::data_local_dir()/fug/sessions/`. 마지막 fallback 부재 (일부 환경)
//! 시 `AppError::Config`.
//!
//! `JsonlPersister` (η-2c) 의 path traversal 검증 (`.` / `..` / `/` / `\`) 가
//! *adapter 측 sanitize* 라 본 모듈의 `generate_session_id` 는 *safe
//! characters 만* (alphanumeric + `_`) emit 의 *호출측 보장*.
//!
//! chat / task 는 `SessionPaths` 를 그대로 공유하고, `generate_session_id` 만
//! `prefix` 인자로 분기(`"chat"` / `"task"`).

use std::path::{Path, PathBuf};

use chrono::Utc;

use fug_types::SessionId;

use crate::error::{AppError, Result};

/// Session 파일 디렉토리 resolve + mkdir.
#[derive(Debug, Clone)]
pub struct SessionPaths {
    dir: PathBuf,
}

impl SessionPaths {
    /// 우선순위 적용 후 `create_dir_all` — 부재 디렉토리 자동 생성.
    ///
    /// # Errors
    ///
    /// - `AppError::Io` — `create_dir_all` 실패 (permission 등).
    /// - `AppError::Config` — 모든 source 부재 시 (`dirs::data_local_dir()` 가
    ///   `None` 인 일부 Linux 환경 + CLI/config override 모두 부재).
    pub fn resolve(cli_override: Option<&Path>, config_override: Option<&Path>) -> Result<Self> {
        let dir = cli_override
            .map(Path::to_path_buf)
            .or_else(|| config_override.map(Path::to_path_buf))
            .or_else(default_sessions_dir)
            .ok_or_else(|| {
                AppError::Config(
                    "sessions_dir 결정 불가 — XDG data dir / --sessions-dir / config 모두 부재"
                        .into(),
                )
            })?;
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// 해석된 디렉토리 경로.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// `dirs::data_local_dir() / fug / sessions` — 일부 환경 None.
fn default_sessions_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("fug").join("sessions"))
}

/// 새 `SessionId` 생성 — `{prefix}_YYYYMMDD_HHMMSS_xxxx` format. `prefix` 는
/// 진입 종류(`"chat"` / `"task"`)를 구분.
///
/// `xxxx` = `(process_id XOR subsec_nanos) & 0xffff` lowercase hex. 1초 안
/// 동일 PID 두 호출 시 충돌 *가능* — 실 사용 자리는 *대화/실행 1개당 1 session*
/// 가정 (사용자 직접 trigger).
///
/// 모든 문자가 alphanumeric + `_` 만 — `JsonlPersister::resolve_session_path`
/// 의 path traversal 거부 trigger 0 (호출자가 safe `prefix` 전달 보장).
pub fn generate_session_id(prefix: &str) -> SessionId {
    let now = Utc::now();
    let pid = std::process::id();
    let suffix = (pid ^ now.timestamp_subsec_nanos()) & 0xffff;
    SessionId(format!(
        "{prefix}_{}_{:04x}",
        now.format("%Y%m%d_%H%M%S"),
        suffix
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_session_id_applies_given_prefix() {
        // arrange + act
        let chat = generate_session_id("chat");
        let task = generate_session_id("task");

        // assert
        assert!(chat.as_ref().starts_with("chat_"));
        assert!(task.as_ref().starts_with("task_"));
    }

    #[test]
    fn generate_session_id_has_expected_total_length() {
        // arrange + act — 4글자 prefix ("chat"/"task") 기준.
        let id = generate_session_id("chat");

        // assert — "chat_" (5) + "YYYYMMDD" (8) + "_" (1) + "HHMMSS" (6) + "_" (1) + "xxxx" (4) = 25.
        assert_eq!(id.as_ref().len(), 25);
    }

    #[test]
    fn generate_session_id_uses_safe_characters_only() {
        // arrange + act
        let id = generate_session_id("chat");

        // assert — JsonlPersister path traversal 거부 (`.` `..` `/` `\`) 안 trigger.
        let s = id.as_ref();
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[test]
    fn generate_session_id_two_calls_likely_differ() {
        // arrange — subsec_nanos 차이로 *대부분의 경우* 다른 id.
        let a = generate_session_id("task");
        std::thread::sleep(std::time::Duration::from_millis(1));
        let b = generate_session_id("task");

        // assert — 1ms gap 이면 다른 nanos → 다른 suffix (drift 가능성 매우 낮음).
        assert_ne!(a.as_ref(), b.as_ref());
    }

    #[test]
    fn resolve_uses_cli_override_first() {
        // arrange — cli override 디렉토리(temp) 가 config / default 보다 우선.
        let tmp = tempfile::tempdir().expect("tempdir");
        let cli_dir = tmp.path().join("cli_sessions");

        // act
        let paths = SessionPaths::resolve(Some(&cli_dir), Some(tmp.path())).expect("resolve OK");

        // assert
        assert_eq!(cli_dir, paths.dir());
        assert!(cli_dir.is_dir(), "create_dir_all 로 생성됨");
    }
}
