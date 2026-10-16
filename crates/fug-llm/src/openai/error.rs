//! OpenAI API HTTP error envelope + 메시지 포맷터 — Responses / Chat
//! Completions 두 sub-module 공유.
//!
//! ground-truth § 6 errors-as-data — HTTP 4xx/5xx 응답 body 를
//! `LlmError::Transport.msg` 형식으로 변환. envelope 자체는 OpenAI 의 표준
//! `{"error": {"message", "type", "code"}}` 모양 — 두 endpoint 가 동일.

use reqwest::StatusCode;
use serde::Deserialize;

/// HTTP 4xx/5xx 응답 body wrapper — `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ErrorResponse {
    pub error: ErrorBody,
}

/// `error` 필드 — message + type + code. OpenAI standard error envelope.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ErrorBody {
    pub message: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub code: Option<String>,
}

/// HTTP 4xx/5xx response body 를 `LlmError::Transport.msg` 형식으로 변환.
/// OpenAI API 의 `{error: {message, type, code}}` 패턴 parse 시도, 실패 시
/// raw body 그대로 임베드.
pub(super) fn format_http_error(status: StatusCode, body: &str) -> String {
    match serde_json::from_str::<ErrorResponse>(body) {
        Ok(parsed) => {
            let code_suffix = match parsed.error.code {
                Some(c) if !c.is_empty() => format!(" ({c})"),
                _ => String::new(),
            };
            let kind_prefix = if parsed.error.kind.is_empty() {
                String::new()
            } else {
                format!(" {}", parsed.error.kind)
            };
            format!(
                "openai {}:{kind_prefix} {}{code_suffix}",
                status.as_u16(),
                parsed.error.message,
            )
        }
        Err(_) => format!("openai {}: {}", status.as_u16(), body),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[rstest]
    fn error_response_deserialize_standard_envelope() {
        // arrange — OpenAI standard error envelope.
        let raw = json!({
            "error": {
                "message": "Incorrect API key provided.",
                "type": "invalid_request_error",
                "code": "invalid_api_key",
            },
        });

        // act
        let resp: ErrorResponse = serde_json::from_value(raw).expect("deserialize");

        // assert
        assert_eq!("Incorrect API key provided.", resp.error.message);
        assert_eq!("invalid_request_error", resp.error.kind);
        assert_eq!(Some("invalid_api_key".to_string()), resp.error.code);
    }

    #[test]
    fn format_http_error_with_openai_error_body() {
        // arrange — OpenAI standard error 모양 (401 invalid_api_key).
        let body = r#"{"error":{"message":"Invalid API key.","type":"invalid_request_error","code":"invalid_api_key"}}"#;

        // act
        let msg = format_http_error(StatusCode::UNAUTHORIZED, body);

        // assert
        assert!(msg.contains("openai 401"));
        assert!(msg.contains("invalid_request_error"));
        assert!(msg.contains("Invalid API key."));
        assert!(msg.contains("invalid_api_key"));
    }

    #[test]
    fn format_http_error_with_error_body_missing_code() {
        // arrange — 일부 4xx 응답 (code 필드 부재).
        let body = r#"{"error":{"message":"Bad request","type":"invalid_request_error"}}"#;

        // act
        let msg = format_http_error(StatusCode::BAD_REQUEST, body);

        // assert — code 없어도 깨끗하게 출력 (괄호 부재).
        assert!(msg.contains("openai 400"));
        assert!(msg.contains("invalid_request_error"));
        assert!(msg.contains("Bad request"));
        assert!(!msg.contains('('));
    }

    #[test]
    fn format_http_error_with_empty_kind_omits_kind_prefix() {
        // arrange — type 필드 부재 (serde default 가 빈 String). kind_prefix
        // 의 String::new() arm 으로 진입.
        let body = r#"{"error":{"message":"Server error"}}"#;

        // act
        let msg = format_http_error(StatusCode::INTERNAL_SERVER_ERROR, body);

        // assert — kind 가 비어 prefix 부재 → ": " 직후 바로 message
        // (kind value 가 출력 중간에 끼지 않음).
        assert_eq!("openai 500: Server error", msg);
    }

    #[test]
    fn format_http_error_with_unparseable_body_falls_back_to_raw() {
        // arrange
        let body = "Internal Server Error";

        // act
        let msg = format_http_error(StatusCode::INTERNAL_SERVER_ERROR, body);

        // assert
        assert!(msg.contains("openai 500"));
        assert!(msg.contains("Internal Server Error"));
    }
}
