//! `fug` — chat (interactive TUI) / task (1-shot headless) 통합 reference
//! application 의 *library* 측면.
//!
//! 본 crate 는 binary 진입점 (`src/main.rs`) + 모듈 묶음 (`src/lib.rs`) 두
//! target 을 가짐. lib 의 *외부 공개 표면 의도 0* — binary 자신 + crate 안
//! integration 테스트 (`tests/`) 의 접근 자리 만 책임. publish 정책은 별 task.
//!
//! 모듈 layout (FUG-143):
//! - `app::{chat, task, shared}` — 진입 + 조립 (D10)
//! - `skill` / `permission` / `slash` / `openai_login` — src 최상위 cross-cutting (D11)
//! - `cli` / `config` / `error` / `defaults` / `mcp` / `session` — 공통 표면

pub mod app;
pub mod cli;
pub mod config;
pub mod error;
pub mod openai_login;
pub mod permission;
pub mod skill;
pub mod slash;
