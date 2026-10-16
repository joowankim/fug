//! OpenAI 자체 OAuth login flow (FUG-130) — fug `login openai`
//! subcommand 의 진입점.
//!
//! FUG-127 의 `~/.codex/auth.json` 빌려쓰기 흐름 (D1 옵션 A) 의 후속 — fug
//! 가 *자체* OAuth flow 직접 수행 (D1 옵션 B). `@openai/codex` Node CLI 의존
//! 해소 + headless 환경 (SSH / Docker / CI) 진입.
//!
//! 흐름은 두 갈래:
//! - [`browser_callback`] — 127.0.0.1:<ephemeral> 임시 listener + 자동 browser
//!   open + PKCE (S256) + state CSRF 차단. 일반 데스크탑 환경 default.
//! - [`device_code`] — TTY 안 user code + verification URL 표시 + polling.
//!   `--device` flag 명시 자리.
//!
//! 산출 token 은 codex CLI 호환 schema 의 `~/.codex/auth.json` (또는
//! `--auth-path` override) 자리에 작성 — FUG-127 의 `fug_llm::openai::auth`
//! 가 그대로 읽기 가능 (`OPENAI_AUTH_MODE=oauth fug --model gpt-5`
//! 자리의 즉시 진입).

pub mod browser_callback;
pub mod device_code;
pub mod pkce;
pub mod state;
pub mod token_store;

use std::path::PathBuf;

use crate::cli::OpenAiLoginArgs;
use crate::error::{AppError, Result};
use token_store::{LoginTokens, write_auth_json};

/// `login openai` subcommand 진입점 — `main.rs` 가 `Command::Login` 분기 안
/// 호출. flag 분기 → flow 진입 → token 저장 → stdout 안내.
pub async fn run_login(args: OpenAiLoginArgs) -> Result<()> {
    let http_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("reqwest client 생성 실패: {e}"),
        })?;

    let tokens: LoginTokens = if args.device {
        device_code::run(&http_client, None).await?
    } else {
        browser_callback::run(&http_client, None).await?
    };

    let path = match args.auth_path {
        Some(p) => p,
        None => default_auth_path()?,
    };
    write_auth_json(&path, &tokens)?;

    println!();
    println!("✓ OpenAI OAuth login 성공 — token 저장 위치: {}", path.display());
    println!("  이제 `OPENAI_AUTH_MODE=oauth fug --model gpt-5` 진입 가능.");
    Ok(())
}

/// `~/.codex/auth.json` default path — `dirs::home_dir()` 의 `.codex/auth.json`.
/// `home_dir()` 가 `None` (sandbox 환경) 시 친화 error.
pub fn default_auth_path() -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| AppError::OpenAiLogin {
        cause: "home dir 부재 — `--auth-path` 명시 또는 HOME env 설정 필요".into(),
    })?;
    Ok(home.join(".codex").join("auth.json"))
}
