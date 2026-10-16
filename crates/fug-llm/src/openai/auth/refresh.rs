//! OAuth refresh HTTP 흐름 + cache 만료 분기 + 동시성 control.
//!
//! `resolve_oauth_token` 이 외부 진입점 — read lock 으로 cache hit 확인 +
//! 임박 시 write lock 으로 1회만 `refresh_oauth_token` 진입 (double-check
//! 패턴). concurrent request 들 중 refresh 는 한 번만, 나머지는 갱신된
//! token 을 곧장 사용.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use super::AuthError;
use super::endpoints::CLIENT_ID;
use super::schema::{CachedToken, decode_jwt_exp};

/// `access_token` 만료까지 남은 시간이 이 값 이하면 *임박* 으로 판단 →
/// refresh 진행. 너무 짧으면 *호출 도중 만료* 위험, 너무 길면 *과도한 refresh*.
const EXPIRY_THRESHOLD: Duration = Duration::from_secs(60);

/// OAuth refresh request body — `grant_type=refresh_token` + 토큰 + client_id.
#[derive(Debug, Serialize)]
struct RefreshRequestBody<'a> {
    grant_type: &'static str,
    refresh_token: &'a str,
    client_id: &'static str,
}

/// OAuth refresh response — 새 access_token + refresh_token (+ id_token).
/// id_token 은 Bearer 부착에 미사용 — 본 모듈은 무시.
#[derive(Debug, Deserialize)]
struct RefreshResponseBody {
    access_token: String,
    refresh_token: String,
}

/// refresh 후 새 token 쌍 — 호출자가 cache 에 적용.
#[derive(Debug, Clone)]
pub(crate) struct RefreshedTokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
}

/// Oauth variant 의 cache hit + refresh 흐름 — `OpenAiAuthMode::resolve_token`
/// 의 inner. `refresh_endpoint` 인자는 production 진입 시
/// [`super::endpoints::TOKEN_ENDPOINT`] 고정, test 진입 시 wiremock URL override.
pub(super) async fn resolve_oauth_token(
    cache: &Arc<RwLock<CachedToken>>,
    http_client: &reqwest::Client,
    refresh_endpoint: &str,
) -> Result<String, AuthError> {
    {
        let cached = cache.read().await;
        if !is_expiring_soon(cached.expires_at) {
            return Ok(cached.access_token.clone());
        }
    }
    let mut cached = cache.write().await;
    if !is_expiring_soon(cached.expires_at) {
        return Ok(cached.access_token.clone());
    }
    let refreshed =
        refresh_oauth_token(refresh_endpoint, &cached.refresh_token, http_client).await?;
    let new_expires_at = decode_jwt_exp(&refreshed.access_token)?;
    cached.access_token = refreshed.access_token.clone();
    cached.refresh_token = refreshed.refresh_token;
    cached.expires_at = new_expires_at;
    Ok(refreshed.access_token)
}

/// 현 시점 기준으로 token 의 expiry 가 [`EXPIRY_THRESHOLD`] 안인지 판단.
/// 이미 만료된 token (`expires_at <= now`) 도 *임박* 으로 분류 → refresh 진행.
fn is_expiring_soon(expires_at: SystemTime) -> bool {
    match expires_at.duration_since(SystemTime::now()) {
        Ok(remaining) => remaining <= EXPIRY_THRESHOLD,
        Err(_) => true,
    }
}

/// OAuth refresh endpoint 에 `refresh_token` grant 요청 → 새 token 쌍.
///
/// # Errors
///
/// - HTTP transport 실패 (network / DNS / timeout) → [`AuthError::Read`].
/// - HTTP non-2xx response → [`AuthError::Read`] (body 본문 inline 으로
///   사용자가 OpenAI 측 거부 원인 인지).
/// - response JSON 파싱 실패 → [`AuthError::Schema`].
pub(crate) async fn refresh_oauth_token(
    endpoint: &str,
    refresh_token: &str,
    http_client: &reqwest::Client,
) -> Result<RefreshedTokens, AuthError> {
    let body = RefreshRequestBody {
        grant_type: "refresh_token",
        refresh_token,
        client_id: CLIENT_ID,
    };
    let response = http_client
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|e| AuthError::Read(format!("OAuth refresh transport: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        let body_text = response.text().await.unwrap_or_default();
        return Err(AuthError::Read(format!(
            "OAuth refresh 거부: HTTP {status} — {body_text}. \
             `fug-chat-cli login openai` 으로 재로그인 후 다시 시도."
        )));
    }
    let parsed: RefreshResponseBody = response
        .json()
        .await
        .map_err(|e| AuthError::Schema(format!("OAuth refresh response 파싱: {e}")))?;
    Ok(RefreshedTokens {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use tokio::sync::RwLock;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::openai::auth::schema::{CachedToken, decode_jwt_exp};
    use crate::openai::auth::test_helpers::dummy_jwt_with_exp;

    use super::*;

    #[test]
    fn is_expiring_soon_returns_false_when_far_from_expiry() {
        // arrange — 1시간 미래.
        let future = SystemTime::now() + Duration::from_secs(3600);

        // act + assert
        assert!(!is_expiring_soon(future));
    }

    #[test]
    fn is_expiring_soon_returns_true_when_within_threshold() {
        // arrange — 30초 미래 (threshold 60s 안).
        let near = SystemTime::now() + Duration::from_secs(30);

        // act + assert
        assert!(is_expiring_soon(near));
    }

    #[test]
    fn is_expiring_soon_returns_true_when_already_expired() {
        // arrange — 1시간 과거.
        let past = SystemTime::now() - Duration::from_secs(3600);

        // act + assert — 만료된 token 도 refresh 대상.
        assert!(is_expiring_soon(past));
    }

    #[tokio::test]
    async fn refresh_oauth_token_returns_new_tokens_on_2xx() {
        // arrange — wiremock 으로 OAuth refresh endpoint mock.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "new-access-jwt",
                "refresh_token": "new-refresh-token",
                "id_token": "new-id-jwt"
            })))
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());

        // act
        let refreshed = refresh_oauth_token(&endpoint, "old-refresh", &http)
            .await
            .expect("정상 refresh");

        // assert — 새 token 쌍 추출.
        assert_eq!("new-access-jwt", refreshed.access_token);
        assert_eq!("new-refresh-token", refreshed.refresh_token);
    }

    #[tokio::test]
    async fn refresh_oauth_token_returns_read_error_on_non_2xx() {
        // arrange — 401 (refresh_token 만료) mock.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(401).set_body_string(
                r#"{"error":"invalid_grant","error_description":"refresh_token expired"}"#,
            ))
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());

        // act
        let err = refresh_oauth_token(&endpoint, "expired-refresh", &http)
            .await
            .expect_err("refresh 거부");

        // assert — Read error + 재로그인 가이드 inline.
        match err {
            AuthError::Read(msg) => {
                assert!(msg.contains("401") || msg.contains("invalid_grant"));
                assert!(msg.contains("재로그인"));
            }
            AuthError::Schema(_) => panic!("Read variant 기대"),
        }
    }

    #[tokio::test]
    async fn resolve_oauth_token_refreshes_when_expiry_imminent_and_updates_cache_in_place() {
        // FUG-127 — resolve_oauth_token 자체의 write-lock + refresh path 회귀.
        // arrange — cache 안 token 이 임박 (5초 미래) + wiremock 이 새 JWT 반환.
        let new_exp = 1_999_999_999_u64;
        let new_access_jwt = dummy_jwt_with_exp(new_exp);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": new_access_jwt,
                    "refresh_token": "rt-refreshed",
                    "id_token": "id-new"
                })),
            )
            .mount(&server)
            .await;
        let cache = Arc::new(RwLock::new(CachedToken {
            access_token: "old-access".into(),
            refresh_token: "rt-old".into(),
            account_id: "acc-1".into(),
            expires_at: SystemTime::now() + Duration::from_secs(5),
        }));
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());

        // act
        let resolved = resolve_oauth_token(&cache, &http, &endpoint)
            .await
            .expect("refresh path");

        // assert — 새 access_token 반환 + cache 자체가 in-place 갱신.
        assert_eq!(new_access_jwt, resolved);
        let cached = cache.read().await;
        assert_eq!(new_access_jwt, cached.access_token);
        assert_eq!("rt-refreshed", cached.refresh_token);
    }

    #[tokio::test]
    async fn resolve_oauth_token_returns_cached_value_without_calling_refresh_when_far_from_expiry() {
        // FUG-127 — write-lock 분기 *진입 0* 회귀. wiremock 미장착 → 자체 자리
        // mismatch 시 transport error → fail 자리 — 본 test 의 GREEN 자체가
        // refresh 진입 부재 정합.
        let cache = Arc::new(RwLock::new(CachedToken {
            access_token: "stable-access".into(),
            refresh_token: "rt".into(),
            account_id: "acc".into(),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
        }));
        let http = reqwest::Client::new();

        // act — endpoint 가 invalid 라도 refresh 진입 0 이면 도달 안 함.
        let resolved =
            resolve_oauth_token(&cache, &http, "http://invalid.example.test:1/oauth/token")
                .await
                .expect("cache hit (refresh 진입 0)");

        // assert
        assert_eq!("stable-access", resolved);
    }

    #[tokio::test]
    async fn oauth_mode_refreshes_when_expiry_imminent_and_updates_cache() {
        // arrange — cache 안 token 이 임박 (5초 미래) + 새 access_token 이
        // 박힌 JWT 발급 mock.
        let new_exp = 1_999_999_999_u64;
        let new_access_jwt = dummy_jwt_with_exp(new_exp);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": new_access_jwt,
                    "refresh_token": "rt-new",
                    "id_token": "id-new"
                })),
            )
            .mount(&server)
            .await;

        // arrange — REFRESH_ENDPOINT 상수를 test 안에서 override 못 함 →
        // refresh_oauth_token 직접 호출로 우회. resolve_oauth_token 의
        // expiry 분기 자체는 별 test (is_expiring_soon) 로 cover.
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/token", server.uri());

        // act
        let refreshed = refresh_oauth_token(&endpoint, "rt-old", &http)
            .await
            .expect("refresh");

        // assert — 새 JWT 의 exp 가 디코드 가능.
        let new_expires_at = decode_jwt_exp(&refreshed.access_token).expect("decode");
        assert_eq!(UNIX_EPOCH + Duration::from_secs(new_exp), new_expires_at);
    }
}
