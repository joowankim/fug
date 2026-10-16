//! builder typestate 회귀 — Default 시작 상태 + base_url override +
//! http_client override.

use crate::gemini::client::{GeminiLlmClient, GeminiLlmClientBuilder, NoApiKey, DEFAULT_BASE_URL};

#[test]
fn builder_with_base_url_override_uses_custom() {
    // arrange + act
    let client = GeminiLlmClient::builder()
        .api_key("k")
        .base_url("http://localhost:1234")
        .build();

    // assert
    assert_eq!("http://localhost:1234", super::client::base_url_of(&client));
}

#[test]
fn builder_default_starts_with_no_api_key_state() {
    // arrange + act — 컴파일 가능 자체 확인 (Default::default 가 NoApiKey
    // 상태에서 시작).
    let _builder: GeminiLlmClientBuilder<NoApiKey> = GeminiLlmClientBuilder::default();
}

#[test]
fn builder_default_base_url_is_google_ai_studio() {
    // arrange + act
    let client = GeminiLlmClient::builder().api_key("k").build();

    // assert
    assert_eq!(DEFAULT_BASE_URL, super::client::base_url_of(&client));
}

#[test]
fn builder_with_http_client_override_uses_custom_client() {
    // arrange — 사용자가 timeout / proxy / TLS 설정을 override 한 reqwest::Client
    // 진입 경로 회귀. 빌더가 custom client 를 받아들이고 build 가 성공.
    let custom = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(7))
        .build()
        .expect("reqwest client build");

    // act — typestate 전이 + http_client 진입 + build.
    let client = GeminiLlmClient::builder()
        .api_key("k")
        .http_client(custom)
        .build();

    // assert — build 성공 + base_url default 유지 (override 안 함).
    assert_eq!(DEFAULT_BASE_URL, super::client::base_url_of(&client));
}
