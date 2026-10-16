//! transport helpers 회귀 — stream_url alt=sse 부착 + format_http_error 의
//! Google API error envelope 파싱 + fallback.

use reqwest::StatusCode;

use crate::gemini::client::transport::{format_http_error, stream_url};

#[test]
fn stream_url_includes_model_path_and_alt_sse() {
    // arrange + act
    let url = stream_url(
        "https://generativelanguage.googleapis.com",
        "gemini-2.5-flash",
    );

    // assert — alt=sse 누락 시 Gemini 가 단일 JSON array 반환 → 본 검증
    // 이 그 함정 회귀 보호.
    assert_eq!(
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
        url,
    );
}

#[test]
fn stream_url_uses_custom_base_url() {
    // arrange + act — mock server / proxy 시나리오.
    let url = stream_url("http://127.0.0.1:1234", "gemini-2.5-flash");

    // assert
    assert!(url.starts_with("http://127.0.0.1:1234/v1beta/models/"));
    assert!(url.ends_with(":streamGenerateContent?alt=sse"));
}

#[test]
fn format_http_error_with_gemini_error_body() {
    // arrange — Google API standard error 모양 (429 RESOURCE_EXHAUSTED).
    let body = r#"{"error":{"code":429,"message":"Resource has been exhausted.","status":"RESOURCE_EXHAUSTED"}}"#;

    // act
    let msg = format_http_error(StatusCode::TOO_MANY_REQUESTS, body);

    // assert
    assert!(msg.contains("gemini 429"));
    assert!(msg.contains("RESOURCE_EXHAUSTED"));
    assert!(msg.contains("Resource has been exhausted."));
}

#[test]
fn format_http_error_with_error_body_missing_status() {
    // arrange — 일부 4xx 응답 (status 필드 부재).
    let body = r#"{"error":{"code":400,"message":"Bad request"}}"#;

    // act
    let msg = format_http_error(StatusCode::BAD_REQUEST, body);

    // assert — Google status 없어도 깨끗하게 출력.
    assert!(msg.contains("gemini 400"));
    assert!(msg.contains("Bad request"));
}

#[test]
fn format_http_error_with_unparseable_body_falls_back_to_raw() {
    // arrange
    let body = "Internal Server Error";

    // act
    let msg = format_http_error(StatusCode::INTERNAL_SERVER_ERROR, body);

    // assert
    assert!(msg.contains("gemini 500"));
    assert!(msg.contains("Internal Server Error"));
}
