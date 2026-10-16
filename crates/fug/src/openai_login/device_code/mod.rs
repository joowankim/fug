//! OAuth Device Authorization Grant (RFC 8628) — FUG-130 D1 의 device-code
//! 흐름.
//!
//! 흐름:
//! 1. [`request::request_device_code`] 가 `/oauth/device/code` 에 `client_id`
//!    + `scope` POST → `device_code` + `user_code` + `verification_uri` 응답.
//! 2. 사용자에게 stdout 출력 — `verification_uri` 방문 + `user_code` 입력 안내.
//! 3. [`polling::poll_token`] 이 `interval` 초마다 `/oauth/token` POST
//!    (device_code grant) — `authorization_pending` 시 계속 / `slow_down` 시
//!    interval 1.5x / `access_denied` / `expired_token` 시 즉시 fail / 2xx
//!    시 [`LoginTokens`] 반환.
//! 4. `expires_in` 초 초과 시 timeout error.
//!
//! 책임 3 분리 (FUG-136):
//! - [`request`] — `/oauth/device/code` 호출 + `DeviceCodeResponse` schema.
//! - [`polling`] — `/oauth/token` polling + `TokenResponse` schema + 4 분기.
//! - 본 모듈 — 흐름 합성 (`run`) + stdout 안내 + endpoints 선택.

pub mod polling;
pub mod request;

use std::time::Duration;

use fug_llm::openai::auth::endpoints::{DEVICE_CODE_ENDPOINT, TOKEN_ENDPOINT};
use tokio::time::Instant;

use crate::error::Result;
use crate::openai_login::token_store::LoginTokens;

pub use polling::{TokenResponse, poll_token};
pub use request::{DeviceCodeResponse, request_device_code};

/// device-code 흐름 top-level orchestrator — production 진입점. stdout 안내
/// 출력 + polling 진행 + token 반환.
///
/// `base_url` 인자는 test 진입 시 wiremock URL override 자리. production 은
/// `None` 전달 — [`DEVICE_CODE_ENDPOINT`] / [`TOKEN_ENDPOINT`] 고정.
pub async fn run(http_client: &reqwest::Client, base_url: Option<&str>) -> Result<LoginTokens> {
    let (device_endpoint, token_endpoint) = endpoints(base_url);
    let device = request_device_code(http_client, &device_endpoint).await?;
    emit_user_instructions(&device);
    let deadline = Instant::now() + Duration::from_secs(device.expires_in);
    let interval = Duration::from_secs(device.interval.max(1));
    let token = poll_token(http_client, &token_endpoint, &device.device_code, interval, deadline)
        .await?;
    Ok(LoginTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        id_token: token.id_token,
    })
}

/// production 한 자리 endpoints + test override 합성.
fn endpoints(base_url: Option<&str>) -> (String, String) {
    match base_url {
        Some(base) => (
            format!("{base}/oauth/device/code"),
            format!("{base}/oauth/token"),
        ),
        None => (DEVICE_CODE_ENDPOINT.to_string(), TOKEN_ENDPOINT.to_string()),
    }
}

/// stdout 안내 — verification URL + user_code (강조). `verification_uri_complete`
/// 가 있으면 보조 안내로 같이.
fn emit_user_instructions(device: &DeviceCodeResponse) {
    println!();
    println!("OpenAI 인증 진행:");
    println!("  1. 다음 URL 방문: {}", device.verification_uri);
    println!("  2. 인증 코드 입력: {}", device.user_code);
    if let Some(complete) = &device.verification_uri_complete {
        println!("  또는 (자동 prefill): {}", complete);
    }
    println!();
}
