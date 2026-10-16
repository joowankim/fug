//! config 분기 — `CLI > config > 코드 default` 우선순위 helper (chat·task 공유, FUG-143).
//!
//! per-crate `Cli`/`Config` 타입 결합을 끊기 위해 **primitive 인자**(`Option<&str>`
//! 등)로 받는다 — 호출자(chat/task setup)가 자기 Cli/config 에서 값을 추출해 전달.
//! `--model` 이 두 진입에서 `Option<String>` 으로 통일(FUG-143)되며 chat 도 본
//! `pick_model` 을 경유(이전엔 clap `default_value` 직접).

use crate::cli::{DEFAULT_MAX_TOKENS, DEFAULT_MODEL};

/// 모델 결정 — CLI > config > [`DEFAULT_MODEL`].
pub fn pick_model(cli_model: Option<&str>, config_model: Option<&str>) -> String {
    cli_model
        .or(config_model)
        .map(str::to_string)
        .unwrap_or_else(|| DEFAULT_MODEL.into())
}

/// system_prompt 결정 — CLI > config > None. chat 의 built-in fallback 은
/// 호출자(app/chat/setup) 가 본 결과에 `.or(builtin)` 으로 덧씌운다.
pub fn pick_system_prompt(cli: Option<&str>, config: Option<&str>) -> Option<String> {
    cli.or(config).map(str::to_string)
}

/// `--max-tokens` 결정 — CLI > config > [`DEFAULT_MAX_TOKENS`].
pub fn pick_max_tokens(cli: Option<u32>, config: Option<u32>) -> u32 {
    cli.or(config).unwrap_or(DEFAULT_MAX_TOKENS)
}

/// `--max-duration` 결정 — CLI > config > None (task 전용 외부 timeout).
pub fn pick_max_duration(cli: Option<u64>, config: Option<u64>) -> Option<u64> {
    cli.or(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_model_prefers_cli_then_config_then_default() {
        // arrange + act + assert — CLI 우선.
        assert_eq!("cli-x", pick_model(Some("cli-x"), Some("cfg-y")));
        // config fallback.
        assert_eq!("cfg-y", pick_model(None, Some("cfg-y")));
        // 둘 다 부재 → DEFAULT_MODEL.
        assert_eq!(DEFAULT_MODEL, pick_model(None, None));
    }

    #[test]
    fn pick_system_prompt_prefers_cli_then_config_then_none() {
        assert_eq!(Some("cli".to_string()), pick_system_prompt(Some("cli"), Some("cfg")));
        assert_eq!(Some("cfg".to_string()), pick_system_prompt(None, Some("cfg")));
        assert_eq!(None, pick_system_prompt(None, None));
    }

    #[test]
    fn pick_max_tokens_prefers_cli_then_config_then_default() {
        assert_eq!(2048, pick_max_tokens(Some(2048), Some(8192)));
        assert_eq!(8192, pick_max_tokens(None, Some(8192)));
        assert_eq!(DEFAULT_MAX_TOKENS, pick_max_tokens(None, None));
    }

    #[test]
    fn pick_max_tokens_passes_through_explicit_zero() {
        // `--max-tokens 0` 명시 시 0 통과 (provider 측 거부 책임 분리).
        assert_eq!(0, pick_max_tokens(Some(0), None));
    }

    #[test]
    fn pick_max_duration_prefers_cli_then_config_then_none() {
        assert_eq!(Some(60), pick_max_duration(Some(60), Some(120)));
        assert_eq!(Some(120), pick_max_duration(None, Some(120)));
        assert_eq!(None, pick_max_duration(None, None));
    }
}
