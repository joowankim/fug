//! OAuth Authorization Code Grant + PKCE — FUG-130 D1 의 browser callback
//! 흐름.
//!
//! 흐름:
//! 1. [`listener::bind_loopback_listener`] — `127.0.0.1:0` 에 listener bind
//!    (ephemeral port — kernel 할당). loopback 한정 (외부 host callback 차단,
//!    D7 정합).
//! 2. PKCE verifier + state 생성 → [`oauth::authorize_url`] 합성 →
//!    `webbrowser::open` 시도, 실패 시 stdout fallback.
//! 3. [`listener::await_callback`] — listener 5분 timeout 안 callback HTTP
//!    request 수신. method `GET` + path `/auth/callback` + state 검증 + code
//!    추출. 다른 path (favicon.ico 등) 는 404 응답 + listener 유지 (다음
//!    connection 대기). state mismatch 또는 `error` 응답 시 즉시 fail (CSRF
//!    / 사용자 거부).
//! 4. [`oauth::exchange_code`] — `/oauth/token` POST (`grant_type=authorization
//!    _code` + code + code_verifier + client_id + redirect_uri) →
//!    [`TokenResponse`].
//!
//! browser flow 의 redirect_uri 는 사전 등록 자리 — codex CLI 가 `http://
//! localhost:1455/auth/callback` 또는 동적 port 의 `http://127.0.0.1:<port>/
//! auth/callback` 등록. 본 구현은 후자 (RFC 8252 § 7.3 native app pattern)
//! 가정 — 수동 검증 (a) 에서 OpenAI 측 검증 통과 확인 필수.
//!
//! 책임 3 분리 (FUG-136):
//! - [`listener`] — TCP listener + minimal HTTP handler (accept / read /
//!   write / state-aware loop).
//! - [`oauth`] — Authorization URL + Token Exchange + URL encoding helper.
//! - [`params`] — callback query 의 의미 매개 (`code` / `state` / `error`) 추출.

pub mod listener;
pub mod oauth;
mod params;

use std::time::Duration;

use fug_llm::openai::auth::endpoints::{AUTHORIZE_ENDPOINT, TOKEN_ENDPOINT};

use crate::error::{AppError, Result};
use crate::openai_login::pkce::{PkceChallenge, PkceVerifier};
use crate::openai_login::state::OauthState;
use crate::openai_login::token_store::LoginTokens;

pub use listener::{await_callback, bind_loopback_listener};
pub use oauth::{authorize_url, exchange_code, redirect_uri_for};

/// OpenAI 측 사전 등록 자리 (codex CLI 정합) 의 redirect_uri path. host /
/// port 는 listener bind 후 동적 합성. [`listener`] 의 path 매칭 자리 +
/// [`oauth::redirect_uri_for`] 의 path suffix 자리 둘 다 사용 — 단일 출처.
pub(super) const CALLBACK_PATH: &str = "/auth/callback";

/// listener accept 의 wall-clock timeout. 5분 — 사용자가 browser 안 OAuth
/// 진행 충분 + 잊혀진 listener 자동 소멸 자리.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// browser flow top-level — production 진입점. `base_url` 인자는 test 진입
/// 시 wiremock URL override, production 은 `None` (공식 endpoint 고정).
pub async fn run(
    http_client: &reqwest::Client,
    base_url: Option<&str>,
) -> Result<LoginTokens> {
    let listener = bind_loopback_listener().await?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("listener 의 port 추출 실패: {e}"),
        })?
        .port();
    let redirect_uri = redirect_uri_for(port);

    let verifier = PkceVerifier::generate();
    let challenge = PkceChallenge::from_verifier(&verifier);
    let state = OauthState::generate();
    let (authorize_endpoint, token_endpoint) = endpoints(base_url);
    let auth_url = authorize_url(&authorize_endpoint, &redirect_uri, &state, &challenge);

    open_browser_or_print_fallback(&auth_url);

    let code = await_callback(listener, &state, CALLBACK_TIMEOUT).await?;
    let token =
        exchange_code(http_client, &token_endpoint, &code, &verifier, &redirect_uri).await?;

    Ok(LoginTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        id_token: token.id_token,
    })
}

/// `base_url` 분기 — production 한 자리 endpoints, test wiremock URL override.
fn endpoints(base_url: Option<&str>) -> (String, String) {
    match base_url {
        Some(base) => (
            format!("{base}/oauth/authorize"),
            format!("{base}/oauth/token"),
        ),
        None => (AUTHORIZE_ENDPOINT.to_string(), TOKEN_ENDPOINT.to_string()),
    }
}

/// `webbrowser::open` 시도 + 실패 시 stdout fallback (RFC 8252 § 4.1 정합 —
/// 진행 차단 X, 사용자 수동 paste 가능).
fn open_browser_or_print_fallback(url: &str) {
    println!();
    println!("OpenAI OAuth 진입 — browser 안 인증 진행:");
    println!("  {}", url);
    if webbrowser::open(url).is_err() {
        println!();
        println!("(browser 자동 open 실패 — 위 URL 을 직접 복사하여 진행하세요.)");
    }
    println!();
}
