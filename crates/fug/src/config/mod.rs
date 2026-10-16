//! config — `fug.toml` 통합 schema(`FugConfig`) + chat/task *effective* 뷰 (FUG-144).
//!
//! `FugConfig` 가 `fug.toml`(top-level 평면 공통키 + `[chat]`/`[task]` section)을
//! 파싱 + load 하고, `resolve_chat()`/`resolve_task()` 가 `[chat]/[task] > top-level`
//! 머지로 `AppConfig`/`TaskConfig`(effective 뷰)를 산출. `CLI > resolved > default`
//! 의 CLI/default 는 `app::shared::pick` 자리.
//!
//! `AppConfig`/`TaskConfig` 는 schema 파싱 대상이 아니라 *resolve 산출물* — 구조체
//! + sub-section(permission/compaction 등)은 `chat`/`task` 모듈에 그대로 유지.

pub mod chat;
pub mod fug;
pub mod task;

pub use chat::AppConfig;
pub use fug::FugConfig;
pub use task::TaskConfig;
