//! wiremock 위 e2e — anthropic cancel mid-stream 시나리오. FUG-119 으로
//! `anthropic_wiremock.rs` 에서 분리. 시나리오 본문은 변경 부재 — 위치만 이동.
//!
//! 시나리오:
//! - Q32: cancel mid-stream → `LlmError::Aborted`

#![cfg(feature = "anthropic")]
#![allow(unused_imports)]

use std::time::Duration;

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::anthropic::*;

// ─── Q32: cancel mid-stream ─────────────────────────────────────────

#[tokio::test]
async fn cancel_mid_stream_yields_aborted_and_stops() {
    // arrange — wiremock 가 응답 *지연* (`set_delay`) → cancel 이 응답
    // 도착 전에 발동되어 select 의 cancel arm 가 우선.
    let server = start_mock_server().await;
    let body = sse_body(&[message_start_evt("msg_cancel", 5)]);

    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(body.into_bytes(), "text/event-stream")
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();

    // act — stream 시작 직후 cancel (별 task 에서 짧은 지연 후 cancel).
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_clone.cancel();
    });

    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — Err(Aborted) yield + 후속 yield 0.
    // (HTTP 응답이 5s 지연이라 응답 도착 전 cancel — single_err_stream 이
    // Err(Transport) 가 아니라 stream! 안 select cancel arm 가 발동.)
    assert!(!events.is_empty(), "stream should yield at least Aborted");
    assert!(matches!(events.last(), Some(Err(LlmError::Aborted))));
}
