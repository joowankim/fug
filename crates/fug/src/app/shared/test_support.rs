//! `#[cfg(test)]` 공유 fixture (FUG-143 D12) — task 진입 sub-module test 가
//! 공유하는 `TaskArgs` 생성 helper. production binary 무영향.
//!
//! 단일 출처 — `TaskArgs` field 진화 시 한 자리만 갱신.

#![cfg(test)]

use std::path::PathBuf;

use crate::cli::TaskArgs;

/// 단위 test 의 `TaskArgs` fixture — prompt / prompt_file 만 명시, 나머지 default.
pub fn dummy_task_args(prompt: Option<&str>, prompt_file: Option<&str>) -> TaskArgs {
    TaskArgs {
        prompt: prompt.map(str::to_string),
        prompt_file: prompt_file.map(PathBuf::from),
        max_duration: None,
        output_file: None,
    }
}
