//! `AppError` — fug 의 통합 Application layer error (chat + task union, FUG-143).
//!
//! chat 진입은 `Result<()>` 로 흐르고 main 이 exit code 1(config 로드 실패만 2)
//! 매핑, task 진입은 [`AppError::as_exit_code`] 로 usage(2)/runtime(1) 매핑 +
//! outcome 의 `Stop` 은 [`stop_exit_code`] 별 매핑. `#[non_exhaustive]` — 비파괴
//! variant 추가.

use fug_types::Stop;
use thiserror::Error;

/// fug 의 모든 에러 분류 (chat + task union). `#[non_exhaustive]` — 비파괴 추가.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AppError {
    /// 파일 시스템 I/O 에러 — config 로드 / sessions dir / jsonl 읽기·쓰기 /
    /// `--prompt-file` read / `--output-file` write 의 공통 진입점.
    #[error("I/O 실패: {0}")]
    Io(#[from] std::io::Error),

    /// config TOML parse / validation 실패 (또는 `--prompt` + `--prompt-file`
    /// 동시 지정 등 usage 오류). inner = 원본 에러 메시지.
    #[error("config 파싱 실패: {0}")]
    Config(String),

    /// (task) `--resume` 시 `persister.load_session` 실패 (파일 부재 / 손상 등).
    #[error("persister load 실패: {0}")]
    PersisterLoad(String),

    /// (task) LLM client builder 실패 (현재 미발생, 향후 진화 자리).
    #[error("LLM build 실패: {0}")]
    LlmBuild(String),

    /// (task) `--prompt` / `--prompt-file` 둘 다 부재 (사용자 입력 자리 부재).
    #[error("--prompt 또는 --prompt-file 필수")]
    NoPrompt,

    /// `--model` prefix 가 알려진 provider 어디에도 매칭 안 됨 (FUG-79 + FUG-127).
    /// 시드 — `claude-*` (Anthropic) / `gemini-*` (Google AI Studio) /
    /// `gpt-*`, `o<digit>-*` (OpenAI).
    #[error("알 수 없는 model provider: '{model}' (claude-* / gemini-* / gpt-* / o<digit>-* prefix 필요)")]
    UnknownProvider { model: String },

    /// `--api-key` flag 부재 + 해당 provider 의 env 변수 부재 (FUG-79).
    /// `provider` 자리 = 사용자에게 *어느 env 를 set 해야 하는지* 안내 위해.
    #[error("API key 부재: --api-key flag 또는 {provider} 의 env 변수 (ANTHROPIC_API_KEY / GEMINI_API_KEY / OPENAI_API_KEY) 중 하나 필요")]
    MissingApiKey { provider: String },

    /// ChatGPT subscription OAuth 진입 실패 (FUG-127) — auth.json 부재 /
    /// schema 변경 / JWT exp 디코드 / refresh 실패 등. 재로그인 절차는
    /// `fug login openai` (또는 외부 codex CLI) 안내.
    #[error("ChatGPT subscription OAuth 실패: {cause}. `fug login openai` 또는 외부 codex CLI 로 재로그인 후 다시 시도.")]
    OpenAiOauth { cause: String },

    /// (chat) ChatGPT subscription OAuth *login flow* 자체 실패 (FUG-130) —
    /// listener bind / state mismatch / browser open / token exchange 거부 /
    /// device-code denied / expires_in timeout 등. 위 `OpenAiOauth` 가 *token
    /// resolve* 실패라면 본 variant 는 *login 흐름 진입* 실패.
    #[error("OpenAI OAuth login 실패: {cause}. `fug login openai [--device]` 으로 다시 시도.")]
    OpenAiLogin { cause: String },
}

impl AppError {
    /// AppError → process exit code 매핑 (task 진입 자리에서 사용).
    ///
    /// - `NoPrompt` / `Config` / `UnknownProvider` / `MissingApiKey` = 2
    ///   (usage 오류 — unix convention).
    /// - 기타 (`Io` / `PersisterLoad` / `LlmBuild` / `OpenAiOauth` / `OpenAiLogin`)
    ///   = 1 (런타임 실패).
    ///
    /// `#[non_exhaustive]` 라 exhaustive match 를 위해 향후 variant 는 *명시 분류*
    /// 필요.
    pub fn as_exit_code(&self) -> i32 {
        match self {
            AppError::NoPrompt
            | AppError::Config(_)
            | AppError::UnknownProvider { .. }
            | AppError::MissingApiKey { .. } => 2,
            AppError::Io(_)
            | AppError::PersisterLoad(_)
            | AppError::LlmBuild(_)
            | AppError::OpenAiOauth { .. }
            | AppError::OpenAiLogin { .. } => 1,
        }
    }
}

/// FUG-141 — `app::shared::llm` 의 `build_llm_client` 실패를 `AppError` 로 흡수
/// (FUG-146 모듈 흡수). 세 variant 모두 데이터 동일 — 1:1 매핑. `build_llm_client(...)?`
/// 가 본 `From` 으로 통과.
impl From<crate::app::shared::llm_error::LlmBuildError> for AppError {
    fn from(e: crate::app::shared::llm_error::LlmBuildError) -> Self {
        use crate::app::shared::llm_error::LlmBuildError as E;
        match e {
            E::UnknownProvider { model } => AppError::UnknownProvider { model },
            E::MissingApiKey { provider } => AppError::MissingApiKey { provider },
            E::OpenAiOauth { cause } => AppError::OpenAiOauth { cause },
        }
    }
}

/// fug 의 통합 `Result` 타입 — main / sub-module 의 공통 반환.
pub type Result<T> = std::result::Result<T, AppError>;

/// `Stop` enum → process exit code 매핑 (task outcome 자리).
///
/// - soft stop (`NoToolCalls` / `AllToolsTerminate` / `ResumeIdle`) = 0.
/// - 기타 (hard stop + 미래 variant) = 1.
///
/// `Stop` 이 `#[non_exhaustive]` 라 wildcard `_` 가 미래 variant 를 *hard(1)*
/// default 로 흡수 — soft/정상 의미 새 variant 등장 시 명시 case 추가 필요.
pub fn stop_exit_code(stop: &Stop) -> i32 {
    match stop {
        Stop::NoToolCalls | Stop::AllToolsTerminate | Stop::ResumeIdle => 0,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use crate::app::shared::llm_error::LlmBuildError;
    use rstest::rstest;

    use super::*;

    #[test]
    fn app_error_io_display_contains_inner_message() {
        // arrange
        let inner = std::io::Error::new(std::io::ErrorKind::NotFound, "missing config");
        let err: AppError = inner.into();

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("I/O 실패"));
        assert!(msg.contains("missing config"));
    }

    #[test]
    fn open_ai_login_display_inlines_cause_and_retry_command() {
        // FUG-130 — login flow 실패 시 *재진입 명령* (`fug login openai [--device]`)
        // 을 inline 표시. cause 본문 보존.
        // arrange
        let err = AppError::OpenAiLogin {
            cause: "listener bind 실패 — port 충돌".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("listener bind 실패 — port 충돌"));
        assert!(msg.contains("fug login openai"));
    }

    #[test]
    fn open_ai_oauth_display_inlines_cause_and_self_login_command() {
        // FUG-130/143 — 재로그인 가이드가 fug 자체 login subcommand + 외부 codex
        // CLI 를 가리킨다. 구 가이드 (npx Node CLI) 잔재 부재.
        // arrange
        let err = AppError::OpenAiOauth {
            cause: "refresh_token 만료".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("refresh_token 만료"));
        assert!(msg.contains("fug login openai"));
        assert!(msg.contains("codex CLI"));
        assert!(!msg.contains("npx"));
    }

    #[test]
    fn unknown_provider_display_lists_all_known_prefixes() {
        // FUG-79/127 — UnknownProvider 메시지가 모든 known prefix 안내.
        // arrange
        let err = AppError::UnknownProvider {
            model: "bedrock-llama-3".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("bedrock-llama-3"));
        assert!(msg.contains("claude-*"));
        assert!(msg.contains("gemini-*"));
        assert!(msg.contains("gpt-*"));
        assert!(msg.contains("o<digit>-*"));
    }

    #[test]
    fn missing_api_key_display_lists_all_known_env_vars() {
        // FUG-79 — MissingApiKey 메시지가 모든 known env 변수 안내.
        // arrange
        let err = AppError::MissingApiKey {
            provider: "openai".into(),
        };

        // act
        let msg = format!("{err}");

        // assert
        assert!(msg.contains("openai"));
        assert!(msg.contains("ANTHROPIC_API_KEY"));
        assert!(msg.contains("GEMINI_API_KEY"));
        assert!(msg.contains("OPENAI_API_KEY"));
    }

    #[test]
    fn from_llm_build_error_maps_each_variant_and_preserves_fug_display() {
        // FUG-141/143 — LlmBuildError → AppError 1:1 매핑 + fug 재로그인 가이드 보존.
        let err: AppError = LlmBuildError::UnknownProvider {
            model: "bedrock-llama-3".into(),
        }
        .into();
        match &err {
            AppError::UnknownProvider { model } => assert_eq!("bedrock-llama-3", model),
            other => panic!("expected UnknownProvider, got {other:?}"),
        }

        let err: AppError = LlmBuildError::MissingApiKey {
            provider: "openai".into(),
        }
        .into();
        match &err {
            AppError::MissingApiKey { provider } => assert_eq!("openai", provider),
            other => panic!("expected MissingApiKey, got {other:?}"),
        }

        let err: AppError = LlmBuildError::OpenAiOauth {
            cause: "refresh_token 만료".into(),
        }
        .into();
        let msg = format!("{err}");
        assert!(msg.contains("refresh_token 만료"));
        assert!(msg.contains("fug login openai"));
    }

    #[rstest]
    #[case::no_prompt(AppError::NoPrompt, 2)]
    #[case::config(AppError::Config("invalid".into()), 2)]
    #[case::unknown_provider(AppError::UnknownProvider { model: "bedrock-llama-3".into() }, 2)]
    #[case::missing_api_key(AppError::MissingApiKey { provider: "gemini".into() }, 2)]
    #[case::io(AppError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")), 1)]
    #[case::persister(AppError::PersisterLoad("corrupt".into()), 1)]
    #[case::llm(AppError::LlmBuild("api_key invalid".into()), 1)]
    #[case::openai_oauth(AppError::OpenAiOauth { cause: "auth.json 부재".into() }, 1)]
    #[case::openai_login(AppError::OpenAiLogin { cause: "port 충돌".into() }, 1)]
    fn app_error_maps_to_exit_code(#[case] err: AppError, #[case] expected: i32) {
        // act + assert
        assert_eq!(expected, err.as_exit_code());
    }

    #[rstest]
    #[case::no_tool_calls(Stop::NoToolCalls, 0)]
    #[case::all_tools_terminate(Stop::AllToolsTerminate, 0)]
    #[case::stop_after_turn(Stop::StopAfterTurn, 1)]
    #[case::external_abort(Stop::ExternalAbort, 1)]
    #[case::stream_error(Stop::StreamError { msg: "x".into() }, 1)]
    #[case::stream_aborted(Stop::StreamAborted, 1)]
    #[case::invalid_resume(Stop::InvalidResume, 1)]
    #[case::resume_idle(Stop::ResumeIdle, 0)]
    fn stop_maps_to_exit_code(#[case] stop: Stop, #[case] expected: i32) {
        // act + assert
        assert_eq!(expected, stop_exit_code(&stop));
    }

    #[test]
    fn io_error_from_std_io_via_question_mark() {
        // arrange — From 자동 변환 자리 회귀.
        fn inner() -> Result<()> {
            std::fs::read_to_string("/tmp/__nonexistent_for_fug__")?;
            Ok(())
        }

        // act
        let result = inner();

        // assert
        assert!(matches!(result, Err(AppError::Io(_))));
    }
}
