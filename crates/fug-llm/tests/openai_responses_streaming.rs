//! wiremock e2e — OpenAI Responses 의 *text + function_call streaming +
//! cancel mid-stream* 시나리오.
//!
//! FUG-114 — 기존 `tests/openai_wiremock.rs` 단일 binary 의 800줄 size-limit
//! 초과를 해소하면서 시나리오 그룹별로 분리. 본 binary 는 *정상 streaming
//! 경로 + interruption* 책임.

#![cfg(feature = "openai")]
#![allow(unused_imports)]

use std::time::Duration;

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmStopReason;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

// ─── 시나리오: text streaming ───────────────────────────────────────

#[tokio::test]
async fn text_streaming_yields_message_start_chunks_and_done_endturn() {
    // arrange — response.created + output_text.delta × 3 + response.completed.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_abc"),
        output_text_delta("msg_1", "Hel"),
        output_text_delta("msg_1", "lo, "),
        output_text_delta("msg_1", "world"),
        response_completed("resp_abc", 10, 5),
    ]);

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .and(header("authorization", "Bearer test-key"))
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
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert — MessageStart(resp_abc) + Chunk × 3 + Done(EndTurn, usage).
    assert_eq!(5, events.len());
    assert!(matches!(&events[0], LlmStreamEvent::MessageStart { id } if id.0 == "resp_abc"));
    assert!(matches!(&events[1], LlmStreamEvent::Chunk { delta } if delta == "Hel"));
    assert!(matches!(&events[2], LlmStreamEvent::Chunk { delta } if delta == "lo, "));
    assert!(matches!(&events[3], LlmStreamEvent::Chunk { delta } if delta == "world"));
    match &events[4] {
        LlmStreamEvent::Done { stop_reason, usage } => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            let u = usage.as_ref().expect("usage present");
            assert_eq!(10, u.input_tokens);
            assert_eq!(5, u.output_tokens);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── 시나리오: function_call streaming ─────────────────────────────

#[tokio::test]
async fn function_call_streams_arguments_then_done_emits_tool_use() {
    // arrange — output_item.added(function_call) + arguments.delta × 2 +
    // response.completed. 첫 args delta 에 name 동봉, 둘째는 부재.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_fc"),
        serde_json::json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {
                "type": "function_call",
                "id": "fc_item_1",
                "call_id": "call_42",
                "name": "search",
                "arguments": "",
            },
        }),
        serde_json::json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_item_1",
            "output_index": 0,
            "delta": "{\"q\"",
        }),
        serde_json::json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_item_1",
            "output_index": 0,
            "delta": ":\"rust\"}",
        }),
        serde_json::json!({
            "type": "response.function_call_arguments.done",
        }),
        response_completed("resp_fc", 20, 8),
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
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert — MessageStart + ToolCallChunk × 2 + Done(ToolUse). 첫 chunk 에
    // name="search" 동봉, 둘째는 None.
    assert_eq!(4, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    match &events[1] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(Some("search".to_string()), *name_delta);
            assert_eq!(Some("{\"q\"".to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[2] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(None, *name_delta); // 둘째는 부재 (kernel push_str 중복 회피).
            assert_eq!(Some(":\"rust\"}".to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[3] {
        LlmStreamEvent::Done { stop_reason, .. } => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── 시나리오: cancel mid-stream ────────────────────────────────────

#[tokio::test]
async fn cancel_mid_stream_yields_aborted_and_stops() {
    // arrange — wiremock 가 응답 *지연* (`set_delay`) → cancel 이 응답 도착
    // 전에 발동되어 select 의 cancel arm 가 우선.
    let server = MockServer::start().await;
    let body = sse_body(&[response_created("resp_x")]);

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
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

    // assert — 마지막 yield 는 Err(Aborted). (HTTP 응답 5s 지연이라 응답
    // 도착 전 cancel — stream! 안 select cancel arm 가 발동.)
    assert!(!events.is_empty(), "stream should yield at least Aborted");
    assert!(matches!(events.last(), Some(Err(LlmError::Aborted))));
}
