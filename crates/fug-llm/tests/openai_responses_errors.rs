//! wiremock e2e — OpenAI Responses 의 *비-2xx + SSE 비정상 흐름* 시나리오.
//!
//! HTTP 4xx (401 / 429), SSE 안 `response.failed` event, SSE inner JSON parse
//! 실패의 4 path 가 모두 `LlmError::Transport` 로 자연 데이터화되고 stream 이
//! 깨끗하게 종료되는지 회귀.

#![cfg(feature = "openai")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmStopReason;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

// ─── 시나리오: HTTP 401 ─────────────────────────────────────────────

#[tokio::test]
async fn http_401_yields_single_transport_error_with_openai_prefix() {
    // arrange — OpenAI standard 401 응답.
    let server = MockServer::start().await;
    let error_body = serde_json::json!({
        "error": {
            "message": "Invalid API key provided.",
            "type": "invalid_request_error",
            "code": "invalid_api_key",
        }
    });

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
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
            assert!(msg.contains("openai 401"), "msg: {msg}");
            assert!(msg.contains("invalid_request_error"), "msg: {msg}");
            assert!(msg.contains("Invalid API key"), "msg: {msg}");
            assert!(msg.contains("invalid_api_key"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── 시나리오: HTTP 429 ─────────────────────────────────────────────

#[tokio::test]
async fn http_429_rate_limit_yields_transport_error_with_status() {
    // arrange — OpenAI standard 429 응답.
    let server = MockServer::start().await;
    let error_body = serde_json::json!({
        "error": {
            "message": "Rate limit reached for requests.",
            "type": "rate_limit_error",
            "code": "rate_limit_exceeded",
        }
    });

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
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
            assert!(msg.contains("openai 429"), "msg: {msg}");
            assert!(msg.contains("rate_limit_error"), "msg: {msg}");
            assert!(msg.contains("Rate limit reached"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── 시나리오: response.failed event ────────────────────────────────

#[tokio::test]
async fn response_failed_event_yields_transport_error_and_stops() {
    // arrange — HTTP 200 + SSE 안 response.failed event. 본 시점에는
    // status="failed" + 추가 chunk 부재.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_bad"),
        serde_json::json!({
            "type": "response.failed",
            "response": {
                "id": "resp_bad",
                "status": "failed",
                "output": [],
            },
        }),
    ]);

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — MessageStart + Err(Transport). 후속 yield 부재.
    assert_eq!(2, events.len());
    assert!(matches!(&events[0], Ok(LlmStreamEvent::MessageStart { .. })));
    match &events[1] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("response.failed"), "msg: {msg}");
            assert!(msg.contains("resp_bad"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── 시나리오: SSE inner JSON parse 실패 ────────────────────────────

#[tokio::test]
async fn malformed_json_in_sse_event_yields_transport_error_and_stops() {
    // arrange — `data: not-json\n\n` — SSE frame 자체는 valid 라
    // eventsource-stream 가 통과시키지만, inner JSON parse 가 실패 →
    // `parse_sse_event` 의 두 번째 갈래 (openai sse json parse) 진입.
    let server = MockServer::start().await;
    let body = "data: not-json\n\n";

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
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

    // assert
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(
                msg.contains("openai sse json parse"),
                "expected JSON parse prefix, msg: {msg}",
            );
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}
