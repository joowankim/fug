//! FUG-141 — multi-provider LLM client 구성의 실패 표면 (chat·task 공유).
//! FUG-146 — `fug/src/app/shared/` 모듈로 흡수 (`pub(crate)`).
//!
//! `build_llm_client` 와 OpenAI 분기 helper 가 반환하는 errors-as-data enum
//! (ground-truth § 6). `crate::error::AppError` 가 `From<LlmBuildError>` 매핑으로
//! 흡수해 사용자 친화 Display 문구(재로그인 가이드 `fug login openai`)를 입힌다.
//! 본 enum 의 Display 는 binary 이름 같은 안내를 *담지 않는* 중립 공통 문구.

use thiserror::Error;

/// `build_llm_client` / OpenAI 분기 helper 의 실패 표면.
///
/// 세 variant 모두 `AppError` 동등 variant 와 *데이터 동일* —
/// `From<LlmBuildError> for AppError` 가 Display 로 흡수하므로 사용자에게 보이는
/// 문구는 변하지 않는다 (refactor — 외부 동작 변경 없음).
#[derive(Debug, Error)]
pub(crate) enum LlmBuildError {
    /// `--model` prefix 가 어느 provider 에도 매칭 안 됨 (claude-* / gemini-* /
    /// gpt-* / o<digit>-* 외).
    #[error(
        "알 수 없는 model provider: '{model}' (claude-* / gemini-* / gpt-* / o<digit>-* prefix 필요)"
    )]
    UnknownProvider { model: String },

    /// provider 의 API key 가 `--api-key` flag / env 변수 양쪽 모두 부재.
    #[error(
        "API key 부재: --api-key flag 또는 {provider} 의 env 변수 (ANTHROPIC_API_KEY / GEMINI_API_KEY / OPENAI_API_KEY) 중 하나 필요"
    )]
    MissingApiKey { provider: String },

    /// ChatGPT subscription OAuth (`~/.codex/auth.json`) 진입 실패. 재로그인
    /// 가이드(binary 이름)는 호출 crate 의 `AppError` Display 자리.
    #[error("ChatGPT subscription OAuth 실패: {cause}")]
    OpenAiOauth { cause: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_provider_display_lists_supported_prefixes() {
        // FUG-141 — UnknownProvider Display 는 4 prefix 안내 포함 (chat·task 공통
        // 문구 회귀).
        // arrange + act
        let msg = format!(
            "{}",
            LlmBuildError::UnknownProvider {
                model: "bedrock-llama-3".into(),
            }
        );

        // assert
        assert!(msg.contains("bedrock-llama-3"));
        assert!(msg.contains("claude-*"));
        assert!(msg.contains("o<digit>-*"));
    }

    #[test]
    fn missing_api_key_display_names_provider_and_env_vars() {
        // FUG-141 — MissingApiKey Display 는 provider + 3 env 변수 안내 포함.
        // arrange + act
        let msg = format!(
            "{}",
            LlmBuildError::MissingApiKey {
                provider: "openai".into(),
            }
        );

        // assert
        assert!(msg.contains("openai"));
        assert!(msg.contains("OPENAI_API_KEY"));
    }

    #[test]
    fn openai_oauth_display_is_binary_neutral() {
        // FUG-141 — 본 enum 의 OpenAiOauth Display 는 binary 이름(`fug-chat-cli`
        // 등)을 *담지 않는다* — 그 안내는 호출 crate 의 AppError 매핑 자리.
        // arrange + act
        let msg = format!(
            "{}",
            LlmBuildError::OpenAiOauth {
                cause: "auth.json read 실패".into(),
            }
        );

        // assert
        assert!(msg.contains("auth.json read 실패"));
        assert!(!msg.contains("fug-chat-cli"), "binary 이름은 매핑 crate 자리");
    }
}
