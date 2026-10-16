//! wiremock 위 e2e — anthropic HTTP error + mid-stream error event 시나리오.
//! FUG-119 으로 `anthropic_wiremock.rs` 에서 분리. 시나리오 본문은 변경 부재 —
//! 위치만 이동.
//!
//! 시나리오:
//! - Q30: HTTP 401 (Err(Transport) 첫 yield)
//! - Q31: mid-stream error event (Err(Transport))

#![cfg(feature = "anthropic")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::anthropic::*;

// ─── Q30: HTTP 401 ──────────────────────────────────────────────────

#[tokio::test]
async fn http_401_yields_single_transport_error_with_anthropic_prefix() {
    // arrange
    let server = start_mock_server().await;
    let error_body = serde_json::json!({
        "type": "error",
        "error": {"type": "authentication_error", "message": "invalid x-api-key"}
    });

    Mock::given(method("POST"))
        .and(path("/v1/messages"))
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
            assert!(msg.contains("anthropic 401"));
            assert!(msg.contains("authentication_error"));
            assert!(msg.contains("invalid x-api-key"));
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ─── Q31: mid-stream error event ────────────────────────────────────

#[tokio::test]
async fn mid_stream_error_event_yields_transport_and_stops() {
    // arrange — MessageStart + Chunk + Error event.
    let server = start_mock_server().await;
    let body = sse_body(&[
        message_start_evt("msg_err", 5),
        content_block_start_text_evt(0),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "partial"}
            }),
        ),
        (
            "error",
            serde_json::json!({
                "type": "error",
                "error": {"type": "overloaded_error", "message": "Overloaded"}
            }),
        ),
        // 이 뒤 event 가 와도 stream close 후라 yield 안 됨.
        message_stop_evt(),
    ]);

    Mock::given(method("POST"))
        .and(path("/v1/messages"))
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

    // assert — MessageStart + Chunk + Err(Transport) 3개. 후속 0.
    assert_eq!(3, events.len());
    assert!(matches!(
        events[0],
        Ok(LlmStreamEvent::MessageStart { .. })
    ));
    assert!(matches!(events[1], Ok(LlmStreamEvent::Chunk { .. })));
    match &events[2] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("anthropic stream error"));
            assert!(msg.contains("overloaded_error"));
        }
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}
