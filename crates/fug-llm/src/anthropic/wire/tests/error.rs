//! HTTP error envelope deserialize 회귀 — `ErrorResponse` 의 `{"type":
//! "error", "error": {...}}` 모양 확인.

use rstest::rstest;
use serde_json::json;

use crate::anthropic::wire::ErrorResponse;

#[rstest]
fn error_response_deserialize_http_4xx_body() {
    // arrange — Anthropic HTTP 401 body.
    let raw = json!({
        "type": "error",
        "error": {"type": "authentication_error", "message": "invalid x-api-key"},
    });

    // act
    let resp: ErrorResponse = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!("error", resp.envelope_type);
    assert_eq!("authentication_error", resp.error.error_type);
    assert_eq!("invalid x-api-key", resp.error.message);
}
