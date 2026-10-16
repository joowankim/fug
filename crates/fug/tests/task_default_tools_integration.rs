//! task `default_tools_integration` (FUG-63, FUG-143 흡수) — `register_task_default_tools`
//! helper 의 *외부 사용자 visibility* 회귀 + `--no-default-tools` flag 분기 시뮬레이션.
//!
//! 검증 자리:
//! - flag 부재 → 4 tool 등록 + `len() / find()` 정합
//! - flag 활성 → registry `is_empty()` 보존

use fug::app::shared::defaults::register_task_default_tools;
use fug_loop::task::TaskToolRegistry;

#[test]
fn default_tools_registered_when_flag_absent() {
    // arrange — flag 부재 시뮬레이션: helper 호출 진입.
    let mut registry = TaskToolRegistry::new();

    // act — `--no-default-tools` 부재 진입 (setup 의 if !cli.no_default_tools 분기).
    register_task_default_tools(&mut registry).expect("default 4 tool 등록 성공");

    // assert — 4 tool 명 정합.
    assert_eq!(4, registry.len());
    assert!(registry.find("bash").is_some());
    assert!(registry.find("read").is_some());
    assert!(registry.find("write").is_some());
    assert!(registry.find("edit").is_some());
}

#[test]
fn no_default_tools_flag_yields_empty_registry() {
    // arrange + act — flag 활성 시뮬레이션: helper 호출 0.
    let registry = TaskToolRegistry::new();

    // assert — registry 빈 상태 보존 (setup 의 분기 false branch).
    assert!(registry.is_empty());
    assert_eq!(0, registry.len());
    assert!(registry.find("bash").is_none());
}
