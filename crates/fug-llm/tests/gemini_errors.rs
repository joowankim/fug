//! wiremock 위 e2e — gemini HTTP error + SSE inner JSON parse 실패 시나리오.
//! FUG-117 으로 `gemini_wiremock.rs` 에서 분리. 시나리오 본문은 변경 부재 —
//! 위치만 이동.
//!
//! 시나리오:
//! - 5: HTTP 401 — `LlmError::Transport` + "gemini 401"
//! - 6: HTTP 429 RESOURCE_EXHAUSTED — `LlmError::Transport` + status 포함
//! - 추가: SSE inner JSON parse 실패 → `LlmError::Transport` + stream 종료

#![cfg(feature = "gemini")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::gemini::*;

// ─── 시나리오 5: HTTP 401 invalid API key ──────────────────────────

#[tokio::test]
async fn http_401_yields_single_transport_error_with_gemini_prefix() {
    // arrange — Google API standard 401 응답.
    let server = MockServer::start().await;
    let error_body = serde_json::json!({
        "error": {
            "code": 401,
            "message": "API key not valid. Please pass a valid API key.",
            "status": "UNAUTHENTICATED",
        }
    });

    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(ResponseTemplate::new(401).set_body_json(error_body))
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — yield 1개 (Err), 후속 yield 0.
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("gemini 401"), "msg: {msg}");
            assert!(msg.contains("UNAUTHENTICATED"), "msg: {msg}");
            assert!(msg.contains("API key not valid"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── 시나리오 6: HTTP 429 rate limit ───────────────────────────────

#[tokio::test]
async fn http_429_resource_exhausted_yields_transport_error_with_status() {
    // arrange — Google API standard 429 응답.
    let server = MockServer::start().await;
    let error_body = serde_json::json!({
        "error": {
            "code": 429,
            "message": "Quota exceeded for quota metric 'Generate Content requests'.",
            "status": "RESOURCE_EXHAUSTED",
        }
    });

    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(ResponseTemplate::new(429).set_body_json(error_body))
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("gemini 429"), "msg: {msg}");
            assert!(msg.contains("RESOURCE_EXHAUSTED"), "msg: {msg}");
            assert!(msg.contains("Quota exceeded"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── SSE inner JSON parse 실패 ─────────────────────────────────────

#[tokio::test]
async fn malformed_json_in_sse_chunk_yields_transport_error_and_stops() {
    // arrange — `data: not-json\n\n` — SSE frame 자체는 valid 라
    // eventsource-stream 가 통과시키지만, inner JSON parse 가 실패 →
    // `parse_sse_chunk` 의 두 번째 갈래 (gemini sse json parse) 진입.
    //
    // 첫 chunk 에 잘못된 JSON 을 두어 MessageStart 합성 *없이* 바로
    // Err yield 회귀 검증.
    let server = MockServer::start().await;
    let body = "data: not-json\n\n";

    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(body.as_bytes().to_vec(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — yield 1개 (Err), 후속 yield 0. msg 에 "gemini sse json parse"
    // prefix 포함.
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(
                msg.contains("gemini sse json parse"),
                "expected JSON parse prefix, msg: {msg}",
            );
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}
