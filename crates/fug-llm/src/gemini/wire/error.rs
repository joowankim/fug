//! Error envelope 모양 — Google API standard error (`{"error": {...}}`).

use serde::Deserialize;

/// HTTP 4xx/5xx 응답 body wrapper — `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::gemini) struct ErrorResponse {
    pub error: ErrorBody,
}

/// `error` 필드 — code + message + status (RESOURCE_EXHAUSTED /
/// INVALID_ARGUMENT 등 Google API enum string). status 부재 응답도
/// 있어 `default`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::gemini) struct ErrorBody {
    pub code: u32,
    pub message: String,
    #[serde(default)]
    pub status: String,
}
