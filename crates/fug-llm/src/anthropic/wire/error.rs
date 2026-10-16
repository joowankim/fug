//! Anthropic Messages API error envelope 모양 — HTTP 4xx/5xx body 및
//! mid-stream `error` event.

use serde::Deserialize;

/// HTTP 4xx/5xx 응답 body 또는 mid-stream `error` event 의 `error` 필드.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct ErrorBody {
    #[serde(rename = "type")]
    pub error_type: String,
    pub message: String,
}

/// HTTP error response body wrapper — `{"type": "error", "error": {...}}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct ErrorResponse {
    #[serde(rename = "type")]
    pub envelope_type: String,
    pub error: ErrorBody,
}
