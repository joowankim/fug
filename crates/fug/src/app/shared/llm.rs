//! FUG-79 — multi-provider LLM client 분기 (chat·task 진입 공유, FUG-141 추출 →
//! FUG-146 `fug/src/app/shared/` 모듈로 흡수).
//!
//! `--model` prefix + env (`OPENAI_AUTH_MODE`) 로 Anthropic / Gemini / OpenAI
//! 중 하나를 골라 `AppLlm` 으로 합성. OpenAI 는 ApiKey / OAuth(`~/.codex/auth.
//! json`) 두 분기. auth.json 경로 / home 조회를 인자 주입으로 분리해 전역 env
//! 없이 단위 테스트 가능 (FUG-134).
//!
//! 실패는 [`super::llm_error::LlmBuildError`] (errors-as-data). `crate::error::
//! AppError` 가 `From<LlmBuildError>` 매핑 — 사용자 친화 문구(재로그인 가이드
//! 등)는 그 매핑 자리.

use futures::stream::BoxStream;
use tokio_util::sync::CancellationToken;

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_llm::anthropic::AnthropicLlmClient;
use fug_llm::gemini::GeminiLlmClient;
use fug_llm::openai::OpenAIResponsesLlmClient;
use fug_types::LlmRequest;

use super::llm_error::LlmBuildError;

/// 본 모듈 내부 Result alias — 모든 실패는 [`LlmBuildError`].
type Result<T> = std::result::Result<T, LlmBuildError>;

// ─── FUG-79: multi-provider LLM client 분기 ─────────────────────────

/// `--model` prefix 로 결정되는 LLM provider — Anthropic / Gemini / OpenAI.
/// fug-kernel `LlmClient` trait 을 자체 impl 하므로 chat 의 `IdleChatBuilder.
/// llm(any: AppLlm)` / task 의 `IdleTaskParams<L: LlmClient>` 한 자리에서 세
/// provider 모두 흐른다.
///
/// enum 자리의 의도 — Box<dyn LlmClient> 동적 dispatch 회피 + concrete type
/// 정합. 후속 provider (Bedrock 등) 추가는 variant 추가 비파괴.
#[derive(Debug)]
pub(crate) enum AppLlm {
    Anthropic(AnthropicLlmClient),
    Gemini(GeminiLlmClient),
    OpenAi(OpenAIResponsesLlmClient),
}

#[async_trait::async_trait]
impl LlmClient for AppLlm {
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, std::result::Result<LlmStreamEvent, LlmError>> {
        match self {
            AppLlm::Anthropic(c) => c.stream(req, cancel).await,
            AppLlm::Gemini(c) => c.stream(req, cancel).await,
            AppLlm::OpenAi(c) => c.stream(req, cancel).await,
        }
    }
}

/// `--model` prefix 가 OpenAI provider 자리인지 — `gpt-*` 또는 `o<digit>-*`
/// 두 패턴. 후자는 o-series (o4-mini / o3 등) 정합 (FUG-127 위험 5의 정합).
fn is_openai_model(model: &str) -> bool {
    if model.starts_with("gpt-") {
        return true;
    }
    if let Some(rest) = model.strip_prefix('o') {
        if let Some(first) = rest.chars().next() {
            return first.is_ascii_digit();
        }
    }
    false
}

/// `--model` prefix 기반 provider 선택 + auth 분기 → `AppLlm`.
///
/// 분기 규칙 (FUG-79 + FUG-127):
/// - `claude-*` → Anthropic, env `ANTHROPIC_API_KEY` 또는 `--api-key`.
/// - `gemini-*` → Gemini, env `GEMINI_API_KEY` 또는 `--api-key`.
/// - `gpt-*` / `o<digit>-*` → OpenAI. `OPENAI_AUTH_MODE` env 분기:
///   - `oauth` → `~/.codex/auth.json` 빌려쓰기 + 진입 시점 stderr disclaimer 1회.
///   - 기타 또는 부재 → 기존 API key 흐름 (`OPENAI_API_KEY` 또는 `--api-key`).
/// - 그 외 prefix → `LlmBuildError::UnknownProvider`.
pub(crate) fn build_llm_client(model: &str, api_key_flag: Option<&str>) -> Result<AppLlm> {
    if model.starts_with("claude-") {
        Ok(AppLlm::Anthropic(build_anthropic_client(
            api_key_flag,
            std::env::var("ANTHROPIC_API_KEY").ok(),
            std::env::var("ANTHROPIC_AUTH_TOKEN").ok(),
        )?))
    } else if model.starts_with("gemini-") {
        let key = resolve_api_key(api_key_flag, "GEMINI_API_KEY", "gemini")?;
        Ok(AppLlm::Gemini(GeminiLlmClient::builder().api_key(key).build()))
    } else if is_openai_model(model) {
        Ok(AppLlm::OpenAi(build_openai_client(api_key_flag)?))
    } else {
        Err(LlmBuildError::UnknownProvider {
            model: model.to_string(),
        })
    }
}

/// FUG-147 — `--model` prefix → context window(최댓값) 매핑. status line 의 ctx
/// budget 분모. [`build_llm_client`] 의 provider prefix 분기를 미러 — *실행
/// 가능한* 모든 모델(4 prefix)이 prefix 로 잡힌다. 모델 *전체 이름* 은 open
/// (날짜 스냅샷 `-20250930` / alias `-latest` / 미래 모델)이라 정확 문자열이
/// 아니라 *prefix* 매칭. prefix 불일치(실행 불가 영역 — `build_llm_client` 가
/// `UnknownProvider` 로 거부)는 200k 방어 default.
///
/// 값 (2026-06 기준):
/// - `gemini-*` → ~1M (`1_048_576`)
/// - `gpt-4.1*` → 1M / 기타 `gpt-*` (`gpt-4o` / `gpt-4-turbo` 등) → 128k
/// - `claude-*` / `o<digit>-*` (o-series) / 그 외 → 200k
///
/// 모델이 진화하면 본 표를 갱신 — UI 표시 근사값이라 약간 부정확해도 실용
/// 영향은 작다 (context budget 표시는 driver 자임, FUG-66 § 3).
pub(crate) fn context_window(model: &str) -> u32 {
    if model.starts_with("gemini-") {
        1_048_576
    } else if model.starts_with("gpt-4.1") {
        1_000_000
    } else if model.starts_with("gpt-") {
        128_000
    } else {
        // claude-* / o-series / prefix 불일치 — 모두 200k.
        200_000
    }
}

/// OpenAI provider 의 OAuth / ApiKey 분기 (FUG-127). `OPENAI_AUTH_MODE=oauth`
/// 명시 시 `~/.codex/auth.json` 진입, 그 외엔 `OPENAI_API_KEY` env 흐름.
///
/// 환경 변수 read 만 본 wrapper 가 맡고 분기 로직은 [`build_openai_client_with`]
/// 에 위임 — 전역 env 없이 분기를 단위 테스트하기 위함 (FUG-134).
fn build_openai_client(api_key_flag: Option<&str>) -> Result<OpenAIResponsesLlmClient> {
    let mode = std::env::var("OPENAI_AUTH_MODE").unwrap_or_default();
    build_openai_client_with(&mode, api_key_flag, codex_auth_json_path)
}

/// [`build_openai_client`] 의 분기 core (FUG-134). `mode` 와 auth.json 경로
/// resolver 를 인자로 받아 환경 변수 / home 의존 없이 테스트 가능.
/// - `mode == "oauth"` → disclaimer 1회 + `resolve_auth_path` 결과로 Oauth client.
/// - 그 외 → flag / `OPENAI_API_KEY` 기반 ApiKey client.
fn build_openai_client_with(
    mode: &str,
    api_key_flag: Option<&str>,
    resolve_auth_path: impl FnOnce() -> Result<std::path::PathBuf>,
) -> Result<OpenAIResponsesLlmClient> {
    if mode == "oauth" {
        emit_openai_oauth_disclaimer_once();
        build_openai_oauth_client(resolve_auth_path()?)
    } else {
        let key = resolve_api_key(api_key_flag, "OPENAI_API_KEY", "openai")?;
        Ok(OpenAIResponsesLlmClient::builder().api_key(key).build())
    }
}

/// `auth_path` 의 `~/.codex/auth.json` 을 읽어 Oauth client 합성 (FUG-127).
/// `build_openai_client` 의 oauth 분기 helper — auth_path 결정 책임은 호출자
/// (production 은 [`codex_auth_json_path`], test 는 tempfile path).
/// `AuthError` → `LlmBuildError::OpenAiOauth` 변환으로 외부 표면 단일.
fn build_openai_oauth_client(auth_path: std::path::PathBuf) -> Result<OpenAIResponsesLlmClient> {
    OpenAIResponsesLlmClient::builder()
        .oauth(auth_path)
        .map(|b| b.build())
        .map_err(|e| LlmBuildError::OpenAiOauth {
            cause: e.to_string(),
        })
}

/// `~/.codex/auth.json` 경로 결정 — `dirs::home_dir()` 의 `.codex/auth.json`.
/// home dir 가 `None` (sandbox 환경) 시 `LlmBuildError::OpenAiOauth` 친화 메시지.
///
/// home 조회를 [`codex_auth_json_path_with`] 에 주입 — None 분기를 전역 상태
/// 없이 단위 테스트하기 위함 (FUG-134).
fn codex_auth_json_path() -> Result<std::path::PathBuf> {
    codex_auth_json_path_with(dirs::home_dir)
}

/// [`codex_auth_json_path`] 의 core (FUG-134). home resolver 를 인자로 받아
/// `None` 분기를 결정적으로 테스트 가능.
fn codex_auth_json_path_with(
    resolve_home: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Result<std::path::PathBuf> {
    let home = resolve_home().ok_or_else(|| LlmBuildError::OpenAiOauth {
        cause: "home dir 부재 — HOME env 명시 또는 명시 path 전달 필요".into(),
    })?;
    Ok(home.join(".codex").join("auth.json"))
}

/// ChatGPT subscription OAuth 진입 시점의 1회 disclaimer (FUG-127 D4). `Once` 로
/// 동일 process 안 중복 출력 차단. 메시지 본문은 [`openai_oauth_disclaimer`] 로
/// 분리 — 내용 회귀를 단위 테스트하기 위함 (FUG-134).
fn emit_openai_oauth_disclaimer_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| eprintln!("{}", openai_oauth_disclaimer()));
}

/// ChatGPT subscription OAuth 의 personal-use disclaimer 문구 (FUG-127 위험 1).
fn openai_oauth_disclaimer() -> &'static str {
    "⚠ ChatGPT subscription OAuth 진입 — OpenAI 측 명문 sanction 부재, \
     personal-use 한정. README §ChatGPT subscription 진입 참조."
}

/// Anthropic 자격 증명 선택 — `--api-key` > `ANTHROPIC_API_KEY` >
/// `ANTHROPIC_AUTH_TOKEN`(Bearer, 예: `ant auth print-credentials
/// --access-token`) > Err. 순서는 Anthropic SDK 와 같다(API key 우선). 빈 값은
/// 부재 취급. env 읽기는 caller 가 맡아 전역 env 없이 테스트한다.
fn build_anthropic_client(
    flag: Option<&str>,
    env_key: Option<String>,
    env_token: Option<String>,
) -> Result<AnthropicLlmClient> {
    let builder = AnthropicLlmClient::builder();
    if let Some(k) = flag.filter(|s| !s.is_empty()) {
        return Ok(builder.api_key(k).build());
    }
    if let Some(k) = env_key.filter(|s| !s.is_empty()) {
        return Ok(builder.api_key(k).build());
    }
    if let Some(t) = env_token.filter(|s| !s.is_empty()) {
        return Ok(builder.auth_token(t).build());
    }
    Err(LlmBuildError::MissingApiKey {
        provider: "anthropic".to_string(),
    })
}

/// `--api-key` flag > provider env var > Err. 빈 flag (`--api-key ""`) 는 부재
/// 취급 (env fallback).
fn resolve_api_key(flag: Option<&str>, env_var: &str, provider: &str) -> Result<String> {
    if let Some(k) = flag.filter(|s| !s.is_empty()) {
        return Ok(k.to_string());
    }
    std::env::var(env_var).map_err(|_| LlmBuildError::MissingApiKey {
        provider: provider.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use serial_test::serial;

    use super::*;

    // ─── ANTHROPIC_AUTH_TOKEN 분기 ─────────────────────────────────────

    #[test]
    fn anthropic_uses_auth_token_when_no_key() {
        let r = build_anthropic_client(None, None, Some("tok".into()));
        assert!(r.is_ok());
    }

    #[test]
    fn anthropic_without_key_or_token_is_missing_api_key() {
        let r = build_anthropic_client(None, Some(String::new()), Some(String::new()));
        assert!(matches!(r, Err(LlmBuildError::MissingApiKey { .. })));
    }

    #[test]
    fn anthropic_prefers_key_over_token() {
        let r = build_anthropic_client(None, Some("k".into()), Some("t".into()));
        assert!(r.is_ok());
    }

    // ─── FUG-79: build_llm_client / resolve_api_key ──────────────────

    #[test]
    fn build_llm_client_claude_prefix_with_explicit_key_uses_anthropic() {
        // arrange + act — claude-* + flag key.
        let llm =
            build_llm_client("claude-opus-4-7", Some("ant-key")).expect("explicit key resolves");

        // assert
        assert!(matches!(llm, AppLlm::Anthropic(_)));
    }

    #[test]
    fn build_llm_client_gemini_prefix_with_explicit_key_uses_gemini() {
        // arrange + act
        let llm = build_llm_client("gemini-2.5-flash", Some("AIza-key")).expect("explicit key");

        // assert
        assert!(matches!(llm, AppLlm::Gemini(_)));
    }

    #[test]
    fn build_llm_client_unknown_prefix_returns_unknown_provider_error() {
        // FUG-127 — gpt-* / o<digit>-* 가 OpenAI 로 매칭 합류 — unknown prefix 는
        // 그 외 prefix (예: `bedrock-llama`).
        // arrange + act
        let err = build_llm_client("bedrock-llama-3", Some("k"))
            .expect_err("unknown prefix should error");

        // assert
        match err {
            LlmBuildError::UnknownProvider { model } => assert_eq!("bedrock-llama-3", model),
            other => panic!("expected UnknownProvider, got {other:?}"),
        }
    }

    #[test]
    #[serial]
    fn build_llm_client_gpt_prefix_with_explicit_key_uses_openai() {
        // FUG-127 — gpt-* prefix → OpenAI (ApiKey mode, OPENAI_AUTH_MODE 기본).
        // FUG-134 — env 조작 → `#[serial]` 로 병렬 runner race 차단.
        unsafe {
            std::env::remove_var("OPENAI_AUTH_MODE");
        }
        let llm = build_llm_client("gpt-4o", Some("sk-test")).expect("OpenAI ApiKey OK");
        assert!(matches!(llm, AppLlm::OpenAi(_)));
    }

    #[test]
    #[serial]
    fn build_llm_client_o_series_prefix_with_explicit_key_uses_openai() {
        // FUG-127 — o<digit>-* prefix → OpenAI.
        // FUG-134 — env 조작 → `#[serial]`.
        unsafe {
            std::env::remove_var("OPENAI_AUTH_MODE");
        }
        let llm = build_llm_client("o4-mini", Some("sk-test")).expect("OpenAI ApiKey OK");
        assert!(matches!(llm, AppLlm::OpenAi(_)));
    }

    #[test]
    #[serial]
    fn build_llm_client_missing_key_for_openai_returns_missing_api_key_error() {
        // FUG-127 — gpt-* + OPENAI_API_KEY 부재 + flag 부재 → MissingApiKey
        // { provider: "openai" }. build_openai_client → build_openai_client_with
        // 의 default 분기를 *전체 경로* (env read 포함) 로 회귀 — helper 레벨
        // build_openai_client_with_default_mode_missing_key... 와 상보.
        // FUG-134 — env 조작 → `#[serial]`.
        unsafe {
            std::env::remove_var("OPENAI_API_KEY");
            std::env::remove_var("OPENAI_AUTH_MODE");
        }

        // act
        let err = build_llm_client("gpt-4o", None).expect_err("missing key should error");

        // assert
        match err {
            LlmBuildError::MissingApiKey { provider } => assert_eq!("openai", provider),
            other => panic!("expected MissingApiKey, got {other:?}"),
        }
    }

    #[test]
    fn context_window_maps_provider_prefixes() {
        // FUG-147 — build_llm_client prefix 분기 미러. prefix 매칭 (전체 이름 open).
        assert_eq!(200_000, context_window("claude-opus-4-7"));
        // 날짜 스냅샷 alias 도 prefix 매칭으로 흡수.
        assert_eq!(200_000, context_window("claude-sonnet-4-6-20250930"));
        assert_eq!(1_048_576, context_window("gemini-2.5-pro"));
        assert_eq!(1_000_000, context_window("gpt-4.1"));
        assert_eq!(128_000, context_window("gpt-4o"));
        assert_eq!(128_000, context_window("gpt-4-turbo"));
        // o-series → 200k.
        assert_eq!(200_000, context_window("o4-mini"));
        // prefix 불일치 (실행 불가 영역) → 200k 방어 default.
        assert_eq!(200_000, context_window("bedrock-llama-3"));
    }

    #[test]
    fn is_openai_model_matches_gpt_and_o_digit_prefixes() {
        // FUG-127 위험 5 — prefix 매핑 회귀.
        assert!(is_openai_model("gpt-4"));
        assert!(is_openai_model("gpt-5"));
        assert!(is_openai_model("gpt-4o"));
        assert!(is_openai_model("o4-mini"));
        assert!(is_openai_model("o3"));

        assert!(!is_openai_model("claude-opus-4-7"));
        assert!(!is_openai_model("gemini-2.5-pro"));
        assert!(!is_openai_model("omni-large"));
        assert!(!is_openai_model(""));
        assert!(!is_openai_model("openai/gpt-4"));
    }

    #[test]
    fn build_openai_oauth_client_with_valid_auth_json_returns_oauth_client() {
        // FUG-127 — codex_auth_json_path 가 가리키는 file 이 정상 schema 일 때
        // OpenAI client 정상 합성. test 자리의 auth_path 자체 자리 명시 (tempfile)
        // → home_dir 의존 0.
        // arrange — 미래 exp (2027) hardcoded JWT (base64url:
        //   header  = {"alg":"none"} → eyJhbGciOiJub25lIn0
        //   payload = {"exp":1799999999} → eyJleHAiOjE3OTk5OTk5OTl9
        //   sig     = "sig" → c2ln).
        let access_jwt = "eyJhbGciOiJub25lIn0.eyJleHAiOjE3OTk5OTk5OTl9.c2ln";
        let auth_text = format!(
            r#"{{
              "tokens": {{
                "access_token": "{access_jwt}",
                "refresh_token": "rt-test",
                "account_id": "acc-test"
              }},
              "last_refresh": "2026-06-08T00:00:00Z"
            }}"#,
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, auth_text).expect("write auth.json");

        // act
        let client = build_openai_oauth_client(auth_path).expect("정상 oauth client");

        // assert — FUG-138 getter 로 Oauth variant 명제 직접 확인 (Debug 본문
        // 우연 의존 부재). Debug 마스킹 회귀는 fug-llm 측 OpenAIResponsesLlmClient::
        // tests::debug_impl_masks_api_key + OpenAiAuthMode::tests::oauth_mode_debug_
        // masks_token_fields_but_keeps_auth_path 두 자리에 이미 존재.
        assert!(client.is_oauth_mode(), "Oauth variant 기대");
    }

    #[test]
    fn build_openai_oauth_client_with_missing_auth_json_returns_openai_oauth_error() {
        // FUG-127 — 부재 path 진입 시 LlmBuildError::OpenAiOauth 합성 + cause 에
        // read 흐름 노출. AppError Display 의 재로그인 가이드 문구 회귀는 각 cli
        // crate 의 error.rs 자리 (crate 별 문구가 다름 — FUG-141 분리).
        // arrange
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("absent.json");

        // act
        let err = match build_openai_oauth_client(auth_path) {
            Ok(_) => panic!("부재 file → LlmBuildError::OpenAiOauth 기대"),
            Err(e) => e,
        };

        // assert
        match err {
            LlmBuildError::OpenAiOauth { cause } => {
                assert!(
                    cause.contains("read") || cause.contains("Read") || cause.contains("auth.json"),
                    "cause 메시지에 read 흐름 노출 기대: {cause}",
                );
            }
            other => panic!("expected OpenAiOauth, got {other:?}"),
        }
    }

    #[test]
    fn emit_openai_oauth_disclaimer_once_is_idempotent_across_repeated_calls() {
        // FUG-127 — Once 의 call_once 한 process 1회만 — 반복 호출 자체가
        // panic 부재 (stderr 출력 검증은 process 격리 어려움 → 호출 가능성
        // 회귀만).
        emit_openai_oauth_disclaimer_once();
        emit_openai_oauth_disclaimer_once();
        emit_openai_oauth_disclaimer_once();
    }

    #[test]
    fn codex_auth_json_path_appends_dot_codex_auth_json_suffix() {
        // FUG-127 — production wrapper 가 real home_dir Some 일 때 path 합성 정합.
        // None 분기는 FUG-134 의 codex_auth_json_path_with_none_home... 가 커버.
        let path = codex_auth_json_path().expect("home_dir Some");
        let suffix = std::path::PathBuf::from(".codex").join("auth.json");
        assert!(
            path.ends_with(&suffix),
            "{path:?} 가 .codex/auth.json suffix 정합 기대",
        );
    }

    // ─── FUG-134: OPENAI_AUTH_MODE 분기 + home None 의존 주입 커버리지 ──────

    #[test]
    fn build_openai_client_with_oauth_mode_routes_to_oauth_branch() {
        // FUG-134 — mode "oauth" 라우팅을 전역 env 없이 검증. auth 경로 resolver
        // 에 정상 auth.json tempfile 을 주입 → Oauth client 합성.
        // arrange — 미래 exp(2027) hardcoded JWT (build_openai_oauth_client 테스트
        // 와 동일 fixture).
        let access_jwt = "eyJhbGciOiJub25lIn0.eyJleHAiOjE3OTk5OTk5OTl9.c2ln";
        let auth_text = format!(
            r#"{{
              "tokens": {{
                "access_token": "{access_jwt}",
                "refresh_token": "rt-test",
                "account_id": "acc-test"
              }},
              "last_refresh": "2026-06-08T00:00:00Z"
            }}"#,
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, auth_text).expect("write auth.json");

        // act — mode "oauth" + 경로 resolver 주입 (env 미사용 → race 0).
        let client =
            build_openai_client_with("oauth", None, || Ok(auth_path)).expect("oauth 분기 client");

        // assert — Oauth variant (FUG-138 getter).
        assert!(client.is_oauth_mode(), "oauth mode 라우팅 기대");
    }

    #[test]
    fn build_openai_client_with_default_mode_routes_to_apikey_branch() {
        // FUG-134 — mode 비-oauth + flag 제공 → ApiKey client (env / resolver 미사용).
        // act — default 분기는 resolver 를 호출하지 않아야 함 (unreachable).
        let client =
            build_openai_client_with("", Some("sk-test"), || -> Result<std::path::PathBuf> {
                unreachable!("default mode 는 auth path resolver 를 호출하지 않는다")
            })
            .expect("apikey 분기 client");

        // assert — ApiKey variant.
        assert!(!client.is_oauth_mode(), "apikey mode 라우팅 기대");
    }

    #[test]
    #[serial]
    fn build_openai_client_with_default_mode_missing_key_returns_missing_api_key_error() {
        // FUG-134 — mode 비-oauth + flag 부재 + OPENAI_API_KEY 부재 → MissingApiKey
        // (라우팅 매트릭스 default 분기 완성). env 조작 → #[serial].
        // arrange
        unsafe {
            std::env::remove_var("OPENAI_API_KEY");
        }

        // act
        let err = build_openai_client_with("", None, || -> Result<std::path::PathBuf> {
            unreachable!("default mode 는 auth path resolver 를 호출하지 않는다")
        })
        .expect_err("키 부재 → MissingApiKey 기대");

        // assert
        match err {
            LlmBuildError::MissingApiKey { provider } => assert_eq!("openai", provider),
            other => panic!("expected MissingApiKey, got {other:?}"),
        }
    }

    #[test]
    fn codex_auth_json_path_with_none_home_returns_openai_oauth_error() {
        // FUG-134 — home resolver 가 None → LlmBuildError::OpenAiOauth 친화 메시지
        // (dirs::home_dir() None 분기를 전역 상태 없이 결정적 검증).
        // act
        let err = codex_auth_json_path_with(|| None).expect_err("home None → OpenAiOauth 기대");

        // assert
        match err {
            LlmBuildError::OpenAiOauth { cause } => {
                assert!(cause.contains("home"), "home 부재 메시지 기대: {cause}");
            }
            other => panic!("expected OpenAiOauth, got {other:?}"),
        }
    }

    #[test]
    fn codex_auth_json_path_with_some_home_appends_codex_auth_json_suffix() {
        // FUG-134 — home resolver 가 Some(fake) → .codex/auth.json 합성 (실 home 의존 0).
        // act
        let path = codex_auth_json_path_with(|| Some(std::path::PathBuf::from("/fake/home")))
            .expect("home Some → Ok");

        // assert
        let expected = std::path::PathBuf::from("/fake/home")
            .join(".codex")
            .join("auth.json");
        assert_eq!(expected, path);
    }

    #[test]
    fn openai_oauth_disclaimer_mentions_personal_use_and_readme() {
        // FUG-134 — personal-use disclaimer 문구 회귀 (FUG-127 위험 1 safety 문구).
        // act
        let msg = openai_oauth_disclaimer();

        // assert
        assert!(msg.contains("personal-use"), "personal-use 한정 명시 기대");
        assert!(msg.contains("README"), "README 참조 명시 기대");
    }

    #[test]
    #[serial]
    fn build_llm_client_missing_key_for_gemini_returns_missing_api_key_error() {
        // arrange — env unset + flag 부재. FUG-134 — `#[serial]` 로 env race
        // 차단.
        unsafe {
            std::env::remove_var("GEMINI_API_KEY");
        }

        // act
        let err = build_llm_client("gemini-2.5-flash", None).expect_err("missing key should error");

        // assert
        match err {
            LlmBuildError::MissingApiKey { provider } => assert_eq!("gemini", provider),
            other => panic!("expected MissingApiKey, got {other:?}"),
        }
    }

    #[test]
    #[serial]
    fn build_llm_client_empty_flag_falls_through_to_env() {
        // arrange — flag "" → env fallback. env unset → MissingApiKey.
        // FUG-134 — `#[serial]` 로 env race 차단.
        unsafe {
            std::env::remove_var("ANTHROPIC_API_KEY");
        }

        // act
        let err = build_llm_client("claude-opus-4-7", Some(""))
            .expect_err("empty flag + no env should error");

        // assert
        match err {
            LlmBuildError::MissingApiKey { provider } => assert_eq!("anthropic", provider),
            other => panic!("expected MissingApiKey, got {other:?}"),
        }
    }
}
