//! `KernelActor` 통합 테스트 공통 helper — `tests/common/mod.rs` 는 cargo 가
//! *binary 아닌 module* 로 인식. 각 `tests/foo.rs` 가 `mod common;` 으로 import.
//!
//! `#[allow(dead_code)]` 는 *binary 별 일부 미사용* (e.g. lifecycle 시나리오 가
//! `MID_RUN_LLM_CHUNK_DELAY` 사용 안 함) 의 warning 회피.

#![allow(dead_code)]

use std::time::Duration;

use fug_kernel::testing::llm_scripts::no_tool_call_script;
use fug_kernel::MockLlm;

/// mid-run abort/shutdown 시뮬용 chunk 간 delay — cancel/shutdown 명령이 *stream
/// 진행 중* 도착 가능한 window 제공.
pub const MID_RUN_LLM_CHUNK_DELAY: Duration = Duration::from_millis(50);

/// Start 송신 후 *mid-run 명령 송신 시점까지* 의 trigger 지연 — pipeline 이
/// *stream 진행 중* (chunk delay 안) 일 때 dispatch 가능한 window.
pub const MID_RUN_TRIGGER_DELAY: Duration = Duration::from_millis(10);

/// `no_tool_call_script` 에 `MID_RUN_LLM_CHUNK_DELAY` 적용 — mid-run 시나리오용.
pub fn slow_no_tool_call_llm() -> MockLlm {
    MockLlm::scripted(no_tool_call_script()).with_delay(MID_RUN_LLM_CHUNK_DELAY)
}
