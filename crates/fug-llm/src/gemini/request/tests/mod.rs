//! `request::*` unit test suite — 책임 그룹별 sub-module.
//!
//! - [`build`] — `build()` base path 회귀 (minimal user-only / empty messages).
//! - [`assistant`] — System extraction + role mapping + ToolCall / ToolResult /
//!   ReasoningContext peek-ahead 매핑 회귀.
//! - [`tools`] — `tools` → wire `Tool` wrapper + schema warn-and-skip 회귀.
//! - [`config`] — generation_config / thinking_config 매핑 회귀.
//! - [`schema`] — `sanitize_schema` + `check_schema_compat` 단독 unit.

use fug_types::LlmRequest;

use super::{build, BuiltRequest};

mod assistant;
mod build;
mod config;
mod schema;
mod tools;

/// 공용 fixture — `build(req)` 의 `.expect("build succeeds")` wrapper.
fn build_ok(req: LlmRequest) -> BuiltRequest {
    build(req).expect("build succeeds")
}
