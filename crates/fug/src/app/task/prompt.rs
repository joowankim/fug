//! `resolve_prompt` — `--prompt` / `--prompt-file` 둘 중 정확히 1개 필수
//! (의미 모호 입력 차단). `app/task/mod.rs::run` 의 첫 단계 자리.

use crate::cli::TaskArgs;
use crate::error::{AppError, Result};

/// `--prompt` 또는 `--prompt-file` 중 정확히 1개 필수.
///
/// clap `conflicts_with` 가 `(Some, Some)` 을 이미 차단하나 *직접 TaskArgs 구성*
/// (테스트 등) 의 type-safe fallback 자리 — *둘 다 명시* 는 `Config` 오류로 거부
/// (의미 모호한 입력).
pub(super) fn resolve_prompt(args: &TaskArgs) -> Result<String> {
    match (&args.prompt, &args.prompt_file) {
        (Some(text), None) => Ok(text.clone()),
        (None, Some(path)) => Ok(std::fs::read_to_string(path)?),
        (None, None) => Err(AppError::NoPrompt),
        (Some(_), Some(_)) => Err(AppError::Config(
            "--prompt 와 --prompt-file 는 동시 지정 불가".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::app::shared::test_support::dummy_task_args;

    #[rstest]
    fn resolve_prompt_reads_prompt_string() {
        // arrange
        let args = dummy_task_args(Some("hello"), None);

        // act
        let actual = resolve_prompt(&args).expect("prompt OK");

        // assert
        assert_eq!("hello", actual);
    }

    #[rstest]
    fn resolve_prompt_reads_prompt_file() {
        // arrange — tempdir 안 prompt 파일.
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("prompt.md");
        std::fs::write(&path, "from file\n").expect("write OK");
        let args = dummy_task_args(None, path.to_str());

        // act
        let actual = resolve_prompt(&args).expect("prompt OK");

        // assert
        assert_eq!("from file\n", actual);
    }

    #[rstest]
    fn resolve_prompt_errors_when_both_absent() {
        // arrange
        let args = dummy_task_args(None, None);

        // act
        let result = resolve_prompt(&args);

        // assert
        assert!(matches!(result, Err(AppError::NoPrompt)));
    }

    #[rstest]
    fn resolve_prompt_both_present_returns_config_error() {
        // arrange — clap conflicts_with 가 이미 차단하나 *type-safe fallback*.
        //   본 분기는 *방어적 자리* — 직접 TaskArgs 구성으로 둘 다 채울 경우
        //   → Config 오류 (의미 모호 입력 거부).
        let args = crate::cli::TaskArgs {
            prompt: Some("x".into()),
            prompt_file: Some(std::path::PathBuf::from("/tmp/y")),
            max_duration: None,
            output_file: None,
        };

        // act
        let result = resolve_prompt(&args);

        // assert
        assert!(matches!(result, Err(AppError::Config(_))));
    }
}
