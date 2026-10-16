//! Stream chunk / response body 모양 — `GenerateContentResponse` +
//! `Candidate` + `UsageMetadata`.
//!
//! Gemini SSE chunk 의 한 event body — `data: {...}\n\n` 의 inner JSON.
//! `responseId` 의 도착 contract / `finishReason` 의 종료 chunk 한정 등
//! 자세한 결정은 부모 `wire` 모듈 doc-comment 참조.

use serde::Deserialize;

use super::request::Content;

// ─── Stream chunk body ───────────────────────────────────────────────

/// SSE chunk 의 한 event body — `data: {...}\n\n` 의 inner JSON.
/// Gemini 의 streaming response 는 각 chunk 가 *동일한*
/// `GenerateContentResponse` 모양 (delta-style 아니라 cumulative-style
/// 도 아님 — chunk 별로 *그 chunk 안의 새 text* 만 포함).
///
/// `responseId` 는 Gemini 2.5+ 가 부착 (stream 전체에서 동일 id, 첫 chunk
/// 에서 추출해 `LlmStreamEvent::MessageStart.id` 로 흐름). 구버전
/// 응답은 부재 → `None`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::gemini) struct GenerateContentResponse {
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    #[serde(skip_serializing_if = "Option::is_none", default, rename = "usageMetadata")]
    pub usage_metadata: Option<UsageMetadata>,
    #[serde(default, rename = "responseId")]
    pub response_id: Option<String>,
}

/// `candidates[]` 의 한 entry. `finishReason` 은 stream 종료 chunk 에서만
/// 도착 — 중간 chunk 는 `None`. `index` 는 multi-candidate 응답 식별자
/// (M1 은 1 candidate 만 사용).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::gemini) struct Candidate {
    pub content: Content,
    #[serde(default, rename = "finishReason")]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub index: Option<u32>,
}

/// `usageMetadata` — stream 마지막 chunk 에서만 도착. M1 은 prompt /
/// candidates / total 만 매핑 (thinking token 분리는 후속 task).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::gemini) struct UsageMetadata {
    #[serde(rename = "promptTokenCount", default)]
    pub prompt_token_count: u32,
    #[serde(rename = "candidatesTokenCount", default)]
    pub candidates_token_count: u32,
    #[serde(rename = "totalTokenCount", default)]
    pub total_token_count: u32,
}
