//! `request::build` 회귀 테스트.
//!
//! 책임 그룹별 sub-module:
//! - `build` — base build path (system / messages / thinking / max_tokens / empty).
//! - `assistant` — Assistant content 변환 (mixed blocks, ToolCall args parse).
//! - `tools` — tool schema 변환 (success + parse failure).
//!
//! 공용 fixture `build_ok` 는 success path 의 `build()` 결과를 unwrap.

use fug_types::LlmRequest;

use crate::anthropic::request::build;
use crate::anthropic::wire::MessageRequestBody;

pub(crate) fn build_ok(req: LlmRequest) -> MessageRequestBody {
    build(req).expect("build succeeds")
}

mod assistant;
mod build;
mod tools;
