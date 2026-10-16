//! `/oauth/device/code` 호출 — RFC 8628 § 3.1.
//!
//! device-code flow 의 *진입* 단계 — fug 가 `client_id` + `scope` POST →
//! 서버가 `device_code` + `user_code` + `verification_uri` 응답. polling
//! 단계 ([`super::polling`]) 의 입력이 본 단계의 산출.

use fug_llm::openai::auth::endpoints::{CLIENT_ID, SCOPE};
use serde::Deserialize;

use crate::error::{AppError, Result};

/// `/oauth/device/code` 응답 — RFC 8628 § 3.2. `verification_uri_complete` 는
/// 선택 (서버가 지원 시 user_code prefilled URL — UX 개선).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default)]
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    /// polling interval (초). 서버 응답 그대로 — RFC 8628 § 3.5.
    pub interval: u64,
}

/// `/oauth/device/code` 호출 — RFC 8628 § 3.1.
///
/// `device_endpoint` 가 production 진입 시
/// [`fug_llm::openai::auth::endpoints::DEVICE_CODE_ENDPOINT`] 고정, test 진입
/// 시 wiremock URL.
pub async fn request_device_code(
    http_client: &reqwest::Client,
    device_endpoint: &str,
) -> Result<DeviceCodeResponse> {
    let form = [("client_id", CLIENT_ID), ("scope", SCOPE)];
    let response = http_client
        .post(device_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("device_code request transport: {e}"),
        })?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AppError::OpenAiLogin {
            cause: format!("device_code request 거부: HTTP {status} — {body}"),
        });
    }
    response
        .json::<DeviceCodeResponse>()
        .await
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("device_code response 파싱: {e}"),
        })
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[tokio::test]
    async fn request_device_code_returns_parsed_struct_on_2xx() {
        // arrange — RFC 8628 § 3.2 정합 response.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/device/code"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "device_code": "dc-abc",
                    "user_code": "USER-CODE",
                    "verification_uri": "https://auth.openai.com/activate",
                    "verification_uri_complete": "https://auth.openai.com/activate?user_code=USER-CODE",
                    "expires_in": 900,
                    "interval": 5
                })),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/device/code", server.uri());

        // act
        let response = request_device_code(&http, &endpoint)
            .await
            .expect("정상 device_code");

        // assert
        assert_eq!("dc-abc", response.device_code);
        assert_eq!("USER-CODE", response.user_code);
        assert_eq!("https://auth.openai.com/activate", response.verification_uri);
        assert_eq!(
            Some("https://auth.openai.com/activate?user_code=USER-CODE".to_string()),
            response.verification_uri_complete,
        );
        assert_eq!(900, response.expires_in);
        assert_eq!(5, response.interval);
    }

    #[tokio::test]
    async fn request_device_code_returns_login_error_on_non_2xx() {
        // arrange — 400 Bad Request (client_id rejection 등).
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/device/code"))
            .respond_with(
                ResponseTemplate::new(400).set_body_string(r#"{"error":"invalid_client"}"#),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let endpoint = format!("{}/oauth/device/code", server.uri());

        // act
        let err = request_device_code(&http, &endpoint)
            .await
            .expect_err("client_id rejection → Err");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("400") || cause.contains("invalid_client"));
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }
}
