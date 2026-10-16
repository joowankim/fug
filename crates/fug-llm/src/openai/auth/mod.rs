//! OpenAI ChatGPT subscription OAuth 인증 모듈 (FUG-127).
//!
//! `~/.codex/auth.json` 의 token 빌려쓰기 + 만료 임박 시 자동 refresh +
//! 동시성 control. fug-chat-cli 가 `OPENAI_AUTH_MODE=oauth` env 명시 시
//! 진입 — Codex backend endpoint (`https://chatgpt.com/backend-api/codex`)
//! 경유.
//!
//! 책임 3 분리 (FUG-128):
//! - [`schema`] — `~/.codex/auth.json` schema + JWT exp claim 디코드.
//! - [`refresh`] — OAuth refresh HTTP 흐름 + cache 만료 분기 + 동시성.
//! - [`mode`] — `OpenAiAuthMode` 외부 진입 API + token 마스킹 Debug.
//!
//! 본 모듈은 *fail-fast* 정책 — auth.json 의 필드 부재 / 타입 불일치 /
//! schema 변경은 silent fallback 없이 즉시 [`AuthError::Schema`] 로 데이터화.

// FUG-127 진행 중 — Oauth variant + builder 합류 시 제거.
#![allow(dead_code)]

pub mod endpoints;
mod mode;
mod refresh;
mod schema;
#[cfg(test)]
mod test_helpers;

pub use mode::OpenAiAuthMode;

/// auth.json 파싱 / refresh 흐름의 데이터화 error.
///
/// `Read` — file I/O 실패 (NotFound / EACCES / dirs::home_dir() None 등).
/// `Schema` — JSON parse 실패 또는 필수 필드 부재 / 타입 불일치. fail-fast
/// 정책 — 사용자가 *fug 갱신 필요성* 인지하도록 메시지 inline.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// `~/.codex/auth.json` 의 file I/O 실패.
    #[error("auth.json read 실패: {0}")]
    Read(String),
    /// auth.json 의 schema 불일치 (필드 부재 / 타입 변경).
    #[error("auth.json schema 불일치: {0}")]
    Schema(String),
}
