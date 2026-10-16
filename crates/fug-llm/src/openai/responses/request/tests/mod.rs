//! `request::build` 단위 test — 책임별 sub-module.
//!
//! FUG-115 — `request/tests.rs` (565줄) 의 권장 200~400 진입을 위해 책임 단위로
//! 분리. 각 sub-module 은 production code (`request/mod.rs`) 의 *책임 단위*
//! 와 매핑 (FUG-118 의 production sub-module 분리 시 1:1 정렬).
//!
//! - [`build`] — message / system 의 base 변환 path.
//! - [`assistant`] — Assistant 안 reasoning + thinking + reasoning context
//!   round-trip + cross-provider drop.
//! - [`tools`] — ToolCall / ToolResult round-trip + ToolSchema 변환 + error
//!   path.
//! - [`capability`] — FUG-104 모델 family heuristic + include 분기.

use fug_types::LlmRequest;

use crate::openai::responses::request::{build, BuiltRequest};

/// `LlmRequest → BuiltRequest` 의 *expect-success* wrapper. 모든 sub-module
/// 의 공용 fixture — 성공 path 를 강조하고 `?` 연산자 부재로 assert 흐름
/// 단순화.
fn build_ok(req: LlmRequest) -> BuiltRequest {
    build(req).expect("build succeeds")
}

mod assistant;
mod build;
mod capability;
mod tools;
