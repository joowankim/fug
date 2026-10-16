//! Gemini wiremock e2e 가 공유하는 helper.
//!
//! 본 모듈은 Rust integration test 의 표준 *common 모듈* idiom — `tests/foo.rs`
//! 가 binary 인 반면 `tests/common/mod.rs` 및 그 sub-module 은 binary 로 분리
//! 부재. 각 gemini integration test binary 가 `mod common;` + `use
//! common::gemini::*;` 로 진입.
//!
//! 본 모듈의 helper 는 *gemini wire 모양* 한정 — openai-specific helper 는
//! `common/mod.rs` top-level 에 잔존. binary 별 사용 helper 차이는 자연 ─
//! module-level `#![allow(dead_code)]` 가 `common/mod.rs` 에서 흡수.

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_llm::gemini::GeminiLlmClient;
use fug_types::{LlmMessage, LlmRequest};
use futures::stream::StreamExt;
use wiremock::MockServer;

pub const TEST_MODEL: &str = "gemini-2.5-flash";

// ─── helpers ────────────────────────────────────────────────────────

/// Gemini SSE chunk 1개 — `data: {json}\n\n`. anthropic 의 `event: <type>\n`
/// line 부재 (Gemini SSE 는 unnamed event 만).
pub fn sse_chunk(data: serde_json::Value) -> String {
    format!("data: {data}\n\n")
}

/// 여러 SSE chunk 를 1 body 로 concat.
pub fn sse_body(chunks: &[serde_json::Value]) -> String {
    chunks.iter().map(|d| sse_chunk(d.clone())).collect::<Vec<_>>().concat()
}

/// 1 user-msg 의 minimal `LlmRequest`.
pub fn simple_request() -> LlmRequest {
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req
}

pub fn build_client(server: &MockServer) -> GeminiLlmClient {
    GeminiLlmClient::builder()
        .api_key("test-key")
        .base_url(server.uri())
        .build()
}

/// `POST /v1beta/models/{model}:streamGenerateContent` 의 경로 — wiremock
/// path matcher 용.
pub fn endpoint_path() -> String {
    format!("/v1beta/models/{TEST_MODEL}:streamGenerateContent")
}

/// stream 의 모든 yield 를 끝까지 수집.
pub async fn collect_all<S>(mut stream: S) -> Vec<Result<LlmStreamEvent, LlmError>>
where
    S: futures::Stream<Item = Result<LlmStreamEvent, LlmError>> + Unpin,
{
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.push(item);
    }
    out
}

/// 텍스트 part chunk (중간 chunk — finishReason / usageMetadata 부재).
pub fn text_chunk(text: &str, response_id: Option<&str>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": text}]},
            "index": 0,
        }],
    });
    if let Some(rid) = response_id {
        v.as_object_mut().unwrap().insert(
            "responseId".into(),
            serde_json::Value::String(rid.into()),
        );
    }
    v
}

/// 마지막 chunk — finishReason + usageMetadata.
pub fn final_chunk(
    finish_reason: &str,
    prompt_tokens: u32,
    output_tokens: u32,
) -> serde_json::Value {
    serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": []},
            "finishReason": finish_reason,
            "index": 0,
        }],
        "usageMetadata": {
            "promptTokenCount": prompt_tokens,
            "candidatesTokenCount": output_tokens,
            "totalTokenCount": prompt_tokens + output_tokens,
        },
    })
}

/// events 안에서 첫 번째 Gemini `ReasoningContextChunk` 의 `opaque_payload`
/// 추출 — Gemini text/functionCall part 의 thoughtSignature round-trip 회귀
/// 가 *공유 사용* (FUG-98 functionCall + FUG-99 text part).
pub fn capture_first_gemini_reasoning_context(events: &[LlmStreamEvent]) -> Option<String> {
    events.iter().find_map(|e| match e {
        LlmStreamEvent::ReasoningContextChunk {
            provider_tag: fug_types::ProviderId::Gemini,
            opaque_payload,
        } => Some(opaque_payload.clone()),
        _ => None,
    })
}
