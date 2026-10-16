//! `GeminiLlmClient` 자체 회귀 — Debug impl 의 api_key 마스킹.
//!
//! `GeminiLlmClient::base_url` 은 private field — 본 sub-module 의 helper
//! `base_url_of` 가 다른 tests 가 사용할 수 있게 가시화. 같은 모듈 안이라
//! private field 접근 가능.

use crate::gemini::client::{GeminiLlmClient, DEFAULT_BASE_URL};

/// private field 접근 helper — `client::tests` 모듈 안에서만 visible. 외부
/// (`crate::*`) 노출 0. 다른 test sub-module (builder / transport) 도 본
/// helper 로 base_url 검증.
pub(super) fn base_url_of(client: &GeminiLlmClient) -> &str {
    // private field 접근 — `client` parent 모듈 안이라 가능.
    &client.base_url
}

#[test]
fn debug_impl_masks_api_key() {
    // arrange
    let client = GeminiLlmClient::builder()
        .api_key("AIzaSECRET12345")
        .build();

    // act
    let debug_str = format!("{client:?}");

    // assert — api_key value 노출 0, 마스킹 표시 존재.
    assert!(!debug_str.contains("SECRET"));
    assert!(!debug_str.contains("AIza"));
    assert!(debug_str.contains("***"));
    assert!(debug_str.contains(DEFAULT_BASE_URL));
}
