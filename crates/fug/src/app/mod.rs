//! fug 의 *app layer* — chat / task / shared 3 모듈 (FUG-143 D10).
//!
//! - `chat` — interactive TUI 진입(`App::run`) + chat 전용 behavior 합성
//!   (`QuitBehavior` + `PermissionPromptBehavior` + Optional `CompactingBehavior`)
//!   + skill turn 의 tool/permission/output policy.
//! - `task` — 1-shot headless 진입(`run`). (M6 흡수 자리)
//! - `shared` — 두 진입이 공유하는 조립 helper (pick / session / mcp / defaults).

pub mod chat;
pub mod shared;
pub mod task;
