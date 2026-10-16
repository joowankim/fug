//! OpenAI Responses 의 wiremock e2e 가 공유하는 helper.
//!
//! 본 모듈은 Rust integration test 의 표준 *common 모듈* idiom — `tests/foo.rs`
//! 가 binary 인 반면 `tests/common/mod.rs` 는 sub-module 로 인식되어 binary
//! 로 분리되지 않는다. 각 integration test binary 가 `mod common;` 로 진입.
//!
//! 각 binary 는 사용 helper 만 명시 import 하므로 본 모듈에 *미사용* dead_code
//! warning 이 한 binary 한정으로 발생할 수 있음 — module-level
//! `#![allow(dead_code)]` 로 흡수 (binary 별 사용 차이는 자연).

#![allow(dead_code)]

#[cfg(feature = "gemini")]
pub mod gemini;

#[cfg(feature = "anthropic")]
pub mod anthropic;

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_llm::openai::OpenAIResponsesLlmClient;
use fug_types::{LlmMessage, LlmRequest};
use futures::stream::StreamExt;
use wiremock::MockServer;

/// OpenAI 의 기본 테스트 모델 (o-series — include reasoning.encrypted_content
/// 동봉 path).
pub const TEST_MODEL: &str = "o4-mini";

/// `POST /v1/responses` 의 경로 — wiremock path matcher.
pub const ENDPOINT_PATH: &str = "/v1/responses";

/// OpenAI SSE event 1개 — `data: {json}\n\n`. `event: <type>` 부재 — inner
/// JSON 의 `"type"` field 가 분기 키. eventsource_stream 의 raw `data:` line
/// 만 추출 → `wire::StreamEvent` deserialize.
pub fn sse_event(data: serde_json::Value) -> String {
    format!("data: {data}\n\n")
}

/// 여러 SSE event 를 1 body 로 concat.
pub fn sse_body(events: &[serde_json::Value]) -> String {
    events.iter().map(|d| sse_event(d.clone())).collect::<Vec<_>>().concat()
}

/// 1 user-msg 의 minimal `LlmRequest` (o-series 모델 사용).
pub fn simple_request() -> LlmRequest {
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req
}

/// 테스트용 `OpenAIResponsesLlmClient` — wiremock 의 base_url + dummy api_key.
pub fn build_client(server: &MockServer) -> OpenAIResponsesLlmClient {
    OpenAIResponsesLlmClient::builder()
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

/// `response.created` event — 첫 SSE event. response object 의 초기 상태.
pub fn response_created(response_id: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "response.created",
        "response": {
            "id": response_id,
            "status": "in_progress",
            "output": [],
        },
    })
}

/// `response.output_text.delta` event — text token delta.
pub fn output_text_delta(item_id: &str, delta: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "response.output_text.delta",
        "item_id": item_id,
        "output_index": 0,
        "delta": delta,
    })
}

/// `response.completed` event — 최종 event + usage.
pub fn response_completed(response_id: &str, in_t: u32, out_t: u32) -> serde_json::Value {
    serde_json::json!({
        "type": "response.completed",
        "response": {
            "id": response_id,
            "status": "completed",
            "output": [],
            "usage": {
                "input_tokens": in_t,
                "output_tokens": out_t,
                "total_tokens": in_t + out_t,
            },
        },
    })
}
