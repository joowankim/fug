//! Test-only utilities — `MockLlm` / `MockTool` / `EchoTool` mock adapter +
//! `fresh_exec_pair` / `fresh_process_env` setup helper + `StageHarness` Turn-Stage
//! tests 공통 fixture.
//!
//! 본 모듈은 *test-only utility* — production 코드는 의존하지 않는다. fug-kernel
//! 의 단위 테스트 (`#[cfg(test)] mod tests`) 와 외부 crate 의 통합 테스트 (ζ-6
//! `tests/` 디렉토리) 가 *동일 mock / helper* 를 공유하도록 `pub mod` 로 노출.
//!
//! 별 crate `fug-kernel-test-utils` 분리는 *YAGNI* — 현재 utility 가 한정적.
//! 종류가 더 늘면 그때 분리 검토.

pub mod actor_harness;
pub mod exec_ctx;
pub mod llm_scripts;
pub mod mock_hooks;
pub mod mock_llm;
pub mod mock_tool;
pub mod persist_error;
pub mod process_env;
pub mod stage_harness;

pub use actor_harness::ActorHarness;
pub use exec_ctx::fresh_exec_pair;
pub use mock_hooks::{AllowHooks, BlockBeforeToolHooks, HangingHooks, StopAfterHooks};
pub use mock_llm::{MockLlm, MultiTurnMockLlm};
pub use mock_tool::{EchoTool, MockTool};
pub use persist_error::CaptureHandler;
pub use process_env::{fresh_process_env, fresh_usage_arc};
pub use stage_harness::{CommitsRx, EmptyLlm, EventsRx, MockClock, NoopHooks, StageHarness};
