//! OAuth Authorization URL + Token Exchange + URL encoding helper.
//!
//! browser flow 의 *OAuth 측면* — TCP listener / HTTP handler 책임 (그것은
//! [`super::listener`]) 부재. 본 모듈은:
//! - [`authorize_url`] — RFC 6749 § 4.1.1 + RFC 7636 § 4.3 의 Authorization URL.
//! - [`redirect_uri_for`] — `http://127.0.0.1:<port>/auth/callback` 합성.
//! - [`exchange_code`] — `/oauth/token` POST (Authorization Code grant + PKCE).
//! - [`percent_encode`] / [`percent_decode`] / [`parse_query_pairs`] —
//!   `url` crate 의존 회피의 minimal URL helper. `super::listener` 도
//!   `parse_query_pairs` 호출 (callback query 처리 자리).

use fug_llm::openai::auth::endpoints::{CLIENT_ID, SCOPE};

use crate::error::{AppError, Result};
use crate::openai_login::device_code::TokenResponse;
use crate::openai_login::pkce::{PkceChallenge, PkceVerifier};
use crate::openai_login::state::OauthState;

use super::CALLBACK_PATH;

/// Authorization URL 합성 — RFC 6749 § 4.1.1 + RFC 7636 § 4.3. 자체 minimal
/// percent-encoder 사용 — `url` crate 의존 회피.
pub fn authorize_url(
    authorize_endpoint: &str,
    redirect_uri: &str,
    state: &OauthState,
    challenge: &PkceChallenge,
) -> String {
    format!(
        "{authorize_endpoint}?response_type=code\
         &client_id={}\
         &redirect_uri={}\
         &state={}\
         &code_challenge={}\
         &code_challenge_method=S256\
         &scope={}",
        percent_encode(CLIENT_ID),
        percent_encode(redirect_uri),
        percent_encode(state.as_str()),
        percent_encode(challenge.as_str()),
        percent_encode(SCOPE),
    )
}

/// `http://127.0.0.1:<port>/auth/callback` redirect_uri 합성. listener port
/// 변경 시 자동 반영 — sandbox / port conflict 환경 정합.
pub fn redirect_uri_for(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK_PATH}")
}

/// `/oauth/token` POST — RFC 6749 § 4.1.3 + RFC 7636 § 4.5.
pub async fn exchange_code(
    http_client: &reqwest::Client,
    token_endpoint: &str,
    code: &str,
    verifier: &PkceVerifier,
    redirect_uri: &str,
) -> Result<TokenResponse> {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier.as_str()),
    ];
    let response = http_client
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("token exchange transport: {e}"),
        })?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AppError::OpenAiLogin {
            cause: format!("token exchange 거부: HTTP {status} — {body}"),
        });
    }
    response
        .json::<TokenResponse>()
        .await
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("token response 파싱: {e}"),
        })
}

/// RFC 3986 § 2.3 unreserved set 한정 raw 보존, 나머지는 `%xx`. browser /
/// OpenAI 측 OAuth 표준 정합 자리.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `%xx` + `+` (form-urlencoded) 자리 디코드. 부정확한 `%` 시퀀스는 그대로
/// 보존 (best-effort — OAuth callback 의 code / state 자리는 OpenAI 가
/// 보낸 정확한 형태 가정).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""),
                16,
            ) {
                out.push(hex);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// query string → key/value pair vec. `&` 분리 + `=` 첫 자리 split + percent
/// 디코드. `super::listener` 의 callback query 처리 자리 공용.
pub(super) fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .filter_map(|kv| {
            let mut parts = kv.splitn(2, '=');
            let k = parts.next()?;
            let v = parts.next().unwrap_or("");
            Some((percent_decode(k), percent_decode(v)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[test]
    fn authorize_url_includes_required_oauth_parameters() {
        // arrange
        let state = OauthState::generate();
        let verifier = PkceVerifier::generate();
        let challenge = PkceChallenge::from_verifier(&verifier);
        let redirect_uri = "http://127.0.0.1:54321/auth/callback";

        // act
        let url = authorize_url(
            "https://auth.openai.com/oauth/authorize",
            redirect_uri,
            &state,
            &challenge,
        );

        // assert — 필수 매개 모두 포함.
        assert!(url.contains("response_type=code"));
        assert!(url.contains("client_id="));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A54321%2Fauth%2Fcallback"));
        assert!(url.contains(&format!("state={}", state.as_str())));
        assert!(url.contains(&format!("code_challenge={}", challenge.as_str())));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("scope=openid"));
    }

    #[test]
    fn redirect_uri_for_uses_loopback_host_and_callback_path() {
        // arrange + act
        let uri = redirect_uri_for(12345);

        // assert — 127.0.0.1 (IPv4 loopback) + 명시 path.
        assert_eq!("http://127.0.0.1:12345/auth/callback", uri);
    }

    #[tokio::test]
    async fn exchange_code_returns_token_response_on_2xx() {
        // arrange
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-browser",
                    "refresh_token": "rt-browser",
                    "id_token": "id-browser"
                })),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());
        let verifier = PkceVerifier::generate();

        // act
        let token = exchange_code(
            &http,
            &endpoint,
            "code-abc",
            &verifier,
            "http://127.0.0.1:1/auth/callback",
        )
        .await
        .expect("정상 exchange");

        // assert
        assert_eq!("at-browser", token.access_token);
        assert_eq!("rt-browser", token.refresh_token);
        assert_eq!("id-browser", token.id_token);
    }

    #[tokio::test]
    async fn exchange_code_returns_login_error_on_non_2xx_with_body_inline() {
        // arrange — 401 invalid_grant (code 만료).
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(401).set_body_string(
                r#"{"error":"invalid_grant","error_description":"code expired"}"#,
            ))
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());
        let verifier = PkceVerifier::generate();

        // act
        let err = exchange_code(
            &http,
            &endpoint,
            "code-expired",
            &verifier,
            "http://127.0.0.1:1/auth/callback",
        )
        .await
        .expect_err("non-2xx → Err");

        // assert — body inline.
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("401") || cause.contains("invalid_grant"));
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }
}
