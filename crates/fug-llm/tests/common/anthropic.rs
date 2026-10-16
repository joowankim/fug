//! Anthropic wiremock e2e 가 공유하는 helper.
//!
//! 본 모듈은 Rust integration test 의 표준 *common 모듈* idiom — `tests/foo.rs`
//! 가 binary 인 반면 `tests/common/mod.rs` 및 그 sub-module 은 binary 로 분리
//! 부재. 각 anthropic integration test binary 가 `mod common;` + `use
//! common::anthropic::*;` 로 진입.
//!
//! 본 모듈의 helper 는 *anthropic wire 모양* 한정 — openai-specific helper 는
//! `common/mod.rs` top-level 에 잔존. binary 별 사용 helper 차이는 자연 ─
//! module-level `#![allow(dead_code)]` 가 `common/mod.rs` 에서 흡수.

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_llm::anthropic::AnthropicLlmClient;
use fug_types::{LlmMessage, LlmRequest};
use futures::stream::StreamExt;
use wiremock::MockServer;

// ─── helpers ────────────────────────────────────────────────────────

/// SSE event 1개를 `event: <type>\ndata: <json>\n\n` 형식으로 직렬화.
pub fn sse_event(event_type: &str, data: serde_json::Value) -> String {
    format!("event: {event_type}\ndata: {data}\n\n")
}

/// 여러 SSE event 를 1 body 로 concat — wiremock 의 `set_body_raw`
/// 에 그대로 전달.
pub fn sse_body(events: &[(&str, serde_json::Value)]) -> String {
    events
        .iter()
        .map(|(t, d)| sse_event(t, d.clone()))
        .collect::<Vec<_>>()
        .concat()
}

/// `message_start` SSE event — 시나리오별로 id / input_tokens 만 다름.
pub fn message_start_evt(id: &str, input_tokens: u32) -> (&'static str, serde_json::Value) {
    (
        "message_start",
        serde_json::json!({
            "type": "message_start",
            "message": {
                "id": id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-opus-4-7",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": input_tokens, "output_tokens": 1}
            }
        }),
    )
}

/// `content_block_start` (text/thinking) — payload 없이 index + kind 만.
pub fn content_block_start_text_evt(index: u32) -> (&'static str, serde_json::Value) {
    (
        "content_block_start",
        serde_json::json!({
            "type": "content_block_start",
            "index": index,
            "content_block": {"type": "text", "text": ""}
        }),
    )
}

pub fn content_block_stop_evt(index: u32) -> (&'static str, serde_json::Value) {
    (
        "content_block_stop",
        serde_json::json!({"type": "content_block_stop", "index": index}),
    )
}

/// `message_delta` event with given stop_reason 문자열 + output_tokens.
pub fn message_delta_evt(stop_reason: &str, output_tokens: u32) -> (&'static str, serde_json::Value) {
    (
        "message_delta",
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": stop_reason, "stop_sequence": null},
            "usage": {"output_tokens": output_tokens}
        }),
    )
}

pub fn message_stop_evt() -> (&'static str, serde_json::Value) {
    (
        "message_stop",
        serde_json::json!({"type": "message_stop"}),
    )
}

/// 1 user-msg 의 minimal `LlmRequest`.
pub fn simple_request() -> LlmRequest {
    let mut req = LlmRequest::new("claude-opus-4-7");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req
}

pub async fn start_mock_server() -> MockServer {
    MockServer::start().await
}

pub fn build_client(server: &MockServer) -> AnthropicLlmClient {
    AnthropicLlmClient::builder()
        .api_key("test-key")
        .base_url(server.uri())
        .build()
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
