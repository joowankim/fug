//! Error envelope deserialize 회귀.

use rstest::rstest;
use serde_json::json;

use crate::gemini::wire::error::ErrorResponse;

#[rstest]
fn error_response_deserialize_rate_limit() {
    // arrange — Gemini 의 429 응답 모양 (Google API standard error).
    let raw = json!({
        "error": {
            "code": 429,
            "message": "Resource has been exhausted.",
            "status": "RESOURCE_EXHAUSTED",
        },
    });

    // act
    let resp: ErrorResponse = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(429, resp.error.code);
    assert_eq!("Resource has been exhausted.", resp.error.message);
    assert_eq!("RESOURCE_EXHAUSTED", resp.error.status);
}

#[rstest]
fn error_response_deserialize_without_status_field() {
    // arrange — 일부 응답 (특히 4xx) 은 status 필드 부재. 기본값 "" 으로
    // deserialize.
    let raw = json!({
        "error": {"code": 400, "message": "Bad request"},
    });

    // act
    let resp: ErrorResponse = serde_json::from_value(raw).expect("deserialize");

    // assert
    assert_eq!(400, resp.error.code);
    assert_eq!("", resp.error.status);
}
