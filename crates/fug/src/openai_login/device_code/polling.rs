//! `/oauth/token` polling — RFC 8628 § 3.4 + § 3.5.
//!
//! device-code flow 의 *대기* 단계 — fug 가 `interval` 초마다 token endpoint
//! POST → 사용자 인증 완료 시 [`TokenResponse`] 반환. `authorization_pending`
//! / `slow_down` / `access_denied` / `expired_token` 4 분기 + transport
//! error 회복 자리.

use std::time::Duration;

use fug_llm::openai::auth::endpoints::CLIENT_ID;
use serde::Deserialize;
use tokio::time::Instant;

use crate::error::{AppError, Result};

/// `/oauth/token` 의 device_code grant 성공 응답 (RFC 8628 § 3.5). browser
/// flow 의 authorization_code grant 도 동일 schema.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub id_token: String,
}

/// `/oauth/token` 의 4xx 응답 — RFC 6749 § 5.2 정합 + RFC 8628 § 3.5 의
/// device-code 전용 `error` 값 (`authorization_pending` / `slow_down` /
/// `access_denied` / `expired_token`).
#[derive(Debug, Clone, Deserialize)]
struct OauthErrorResponse {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// 한 cycle 의 polling 결과 — `poll_token` 의 loop 가 다음 cycle 의 *분기*
/// 자리만 결정 (deadline 가드 + sleep + outcome match).
enum PollOutcome {
    /// 2xx — 사용자 인증 완료, token 받음.
    Ready(TokenResponse),
    /// `authorization_pending` 또는 transport error — interval 그대로 다음 cycle.
    Continue,
    /// `slow_down` — 다음 cycle 의 interval 1.5x 증가.
    SlowDown,
}

/// `/oauth/token` polling — RFC 8628 § 3.4 + § 3.5.
///
/// `deadline` 은 호출자가 합성 — 일반적으로 `Instant::now() +
/// Duration::from_secs(device_response.expires_in)`. test 는 짧은 deadline
/// 으로 timeout 흐름 회귀.
///
/// `initial_interval` 은 *초기값* — `slow_down` 응답마다 1.5x 증가하며
/// 다음 polling 으로 전달.
pub async fn poll_token(
    http_client: &reqwest::Client,
    token_endpoint: &str,
    device_code: &str,
    initial_interval: Duration,
    deadline: Instant,
) -> Result<TokenResponse> {
    let mut interval = initial_interval;
    loop {
        if Instant::now() >= deadline {
            return Err(AppError::OpenAiLogin {
                cause: "device-code 인증 expires_in 초과 — `fug login \
                        openai --device` 으로 다시 시도"
                    .into(),
            });
        }
        tokio::time::sleep(interval).await;
        match request_token_once(http_client, token_endpoint, device_code).await? {
            PollOutcome::Ready(token) => return Ok(token),
            PollOutcome::Continue => continue,
            PollOutcome::SlowDown => interval = interval.mul_f32(1.5),
        }
    }
}

/// 한 polling cycle 의 HTTP 진입 — `/oauth/token` POST 1회 + 응답 → outcome
/// 분기. transport error (network 단절 / DNS) 는 `Continue` 분류 — D9 의
/// network 단절 회복 자리 (다음 cycle 의 interval 진입).
async fn request_token_once(
    http_client: &reqwest::Client,
    token_endpoint: &str,
    device_code: &str,
) -> Result<PollOutcome> {
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", device_code),
        ("client_id", CLIENT_ID),
    ];
    let response = match http_client.post(token_endpoint).form(&form).send().await {
        Ok(r) => r,
        Err(_) => return Ok(PollOutcome::Continue),
    };
    let status = response.status();
    if status.is_success() {
        let parsed = response
            .json::<TokenResponse>()
            .await
            .map_err(|e| AppError::OpenAiLogin {
                cause: format!("token response 파싱: {e}"),
            })?;
        return Ok(PollOutcome::Ready(parsed));
    }
    let body = response.text().await.unwrap_or_default();
    let parsed: OauthErrorResponse =
        serde_json::from_str(&body).map_err(|_| AppError::OpenAiLogin {
            cause: format!("token polling 거부: HTTP {status} — {body}"),
        })?;
    classify_oauth_error(&parsed)
}

/// RFC 8628 § 3.5 의 4 device-code error 값 + 기타 OAuth 거부 분기.
fn classify_oauth_error(err: &OauthErrorResponse) -> Result<PollOutcome> {
    match err.error.as_str() {
        "authorization_pending" => Ok(PollOutcome::Continue),
        "slow_down" => Ok(PollOutcome::SlowDown),
        "access_denied" => Err(AppError::OpenAiLogin {
            cause: "device-code 인증 거부 (access_denied)".into(),
        }),
        "expired_token" => Err(AppError::OpenAiLogin {
            cause: "device-code 만료 (expired_token) — 다시 시도".into(),
        }),
        other => {
            let desc = err.error_description.clone().unwrap_or_default();
            Err(AppError::OpenAiLogin {
                cause: format!("token polling 거부: {other} — {desc}"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use tokio::time::Instant;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::*;

    #[tokio::test]
    async fn poll_token_returns_login_tokens_after_authorization_pending_followed_by_2xx() {
        // arrange — 첫 두 polling 은 authorization_pending, 세 번째에 200.
        let counter = Arc::new(AtomicU64::new(0));
        let counter_for_resp = Arc::clone(&counter);

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(move |_: &Request| {
                let n = counter_for_resp.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    ResponseTemplate::new(400).set_body_json(serde_json::json!({
                        "error": "authorization_pending"
                    }))
                } else {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "access_token": "at-final",
                        "refresh_token": "rt-final",
                        "id_token": "id-final"
                    }))
                }
            })
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());

        // act — interval 짧게 (10ms) 빠른 회귀. deadline 충분히 길게 (10s).
        let deadline = Instant::now() + Duration::from_secs(10);
        let token = poll_token(&http, &endpoint, "dc-xyz", Duration::from_millis(10), deadline)
            .await
            .expect("결국 2xx");

        // assert — polling 3회 후 token.
        assert_eq!(3, counter.load(Ordering::SeqCst));
        assert_eq!("at-final", token.access_token);
        assert_eq!("rt-final", token.refresh_token);
        assert_eq!("id-final", token.id_token);
    }

    #[tokio::test]
    async fn poll_token_returns_immediate_error_on_access_denied() {
        // arrange — 사용자가 인증 거부.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_json(serde_json::json!({ "error": "access_denied" })),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());
        let deadline = Instant::now() + Duration::from_secs(10);

        // act
        let err = poll_token(&http, &endpoint, "dc", Duration::from_millis(10), deadline)
            .await
            .expect_err("access_denied → Err");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => assert!(cause.contains("access_denied")),
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn poll_token_returns_login_error_on_deadline_exceeded() {
        // arrange — polling 응답을 받기 전 deadline 초과. 응답 자체는 정상이
        // 지만 deadline 가 즉시 만료.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_json(serde_json::json!({ "error": "authorization_pending" })),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());
        // 이미 만료된 deadline.
        let deadline = Instant::now() - Duration::from_secs(1);

        // act
        let err = poll_token(&http, &endpoint, "dc", Duration::from_millis(10), deadline)
            .await
            .expect_err("deadline 초과 → Err");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => assert!(cause.contains("expires_in")),
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn poll_token_increases_interval_on_slow_down() {
        // arrange — 첫 polling = slow_down, 두 번째 = 2xx.
        let counter = Arc::new(AtomicU64::new(0));
        let counter_for_resp = Arc::clone(&counter);

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(move |_: &Request| {
                let n = counter_for_resp.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    ResponseTemplate::new(400)
                        .set_body_json(serde_json::json!({ "error": "slow_down" }))
                } else {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "access_token": "at",
                        "refresh_token": "rt",
                        "id_token": "id"
                    }))
                }
            })
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());
        let deadline = Instant::now() + Duration::from_secs(10);
        let initial_interval = Duration::from_millis(20);

        // act — wall-clock 으로 elapsed 측정 (정확한 interval 검증은 어려우니
        // *expected min* (initial + initial*1.5 = 50ms) 보다 ≥ 인지만).
        let started = Instant::now();
        poll_token(&http, &endpoint, "dc", initial_interval, deadline)
            .await
            .expect("slow_down 후 2xx");
        let elapsed = started.elapsed();

        // assert — counter 2회 + elapsed >= 50ms (= 20 + 30) approximation.
        assert_eq!(2, counter.load(Ordering::SeqCst));
        assert!(
            elapsed >= Duration::from_millis(50),
            "slow_down interval 1.5x → 50ms 이상 진행 기대 (실제 {:?})",
            elapsed,
        );
    }
}
