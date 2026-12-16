//! wiremock 위 e2e — anthropic text / tool_use / thinking streaming 시나리오.
//! FUG-119 으로 `anthropic_wiremock.rs` 에서 분리. 시나리오 본문은 변경 부재 —
//! 위치만 이동.
//!
//! 시나리오:
//! - Q27: 텍스트 1 turn (MessageStart + Chunk × N + Done)
//! - Q28: tool call 1 turn (ToolCallChunk name + args)
//! - Q29: thinking + 텍스트 (ReasoningTraceChunk + Chunk + Done)

#![cfg(feature = "anthropic")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, LlmStopReason};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::anthropic::*;

// ─── Q27: 텍스트 1 turn ─────────────────────────────────────────────

#[tokio::test]
async fn text_only_turn_yields_message_start_chunks_and_done() {
    // arrange — wiremock 가 SSE body 반환 (MessageStart + ContentBlockStart
    // text + 2 TextDelta + ContentBlockStop + MessageDelta + MessageStop).
    let server = start_mock_server().await;
    let body = sse_body(&[
        message_start_evt("msg_text", 10),
        content_block_start_text_evt(0),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "Hel"}
            }),
        ),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "lo"}
            }),
        ),
        content_block_stop_evt(0),
        message_delta_evt("end_turn", 5),
        message_stop_evt(),
    ]);

    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "test-key"))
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
    let events: Vec<_> = collect_all(stream).await.into_iter().collect();

    // assert — 시퀀스: MessageStart, Chunk("Hel"), Chunk("lo"), Done(EndTurn).
    let unwrapped: Vec<LlmStreamEvent> =
        events.into_iter().map(|r| r.expect("ok")).collect();
    assert_eq!(4, unwrapped.len());
    assert!(matches!(&unwrapped[0], LlmStreamEvent::MessageStart { id } if id.0 == "msg_text"));
    assert!(matches!(&unwrapped[1], LlmStreamEvent::Chunk { delta } if delta == "Hel"));
    assert!(matches!(&unwrapped[2], LlmStreamEvent::Chunk { delta } if delta == "lo"));
    match &unwrapped[3] {
        LlmStreamEvent::Done { stop_reason, usage } => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            let u = usage.as_ref().expect("usage present");
            assert_eq!(10, u.input_tokens);
            assert_eq!(5, u.output_tokens);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── Q28: tool call 1 turn ──────────────────────────────────────────

#[tokio::test]
async fn tool_use_turn_yields_tool_call_chunk_name_and_args() {
    // arrange
    let server = start_mock_server().await;
    let body = sse_body(&[
        message_start_evt("msg_tool", 20),
        (
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_42",
                    "name": "search",
                    "input": {}
                }
            }),
        ),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": "{\"q\":"}
            }),
        ),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": "\"rust\"}"}
            }),
        ),
        content_block_stop_evt(0),
        message_delta_evt("tool_use", 8),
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
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert — MessageStart + ToolCallChunk(name=Some(search), args=None) +
    // ToolCallChunk(args=Some("{\"q\":")) + ToolCallChunk(args=Some("\"rust\"}")) +
    // Done(ToolUse).
    assert_eq!(5, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    match &events[1] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("toolu_42", id.0);
            assert_eq!(Some("search".to_string()), *name_delta);
            assert_eq!(None, *args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[2] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("toolu_42", id.0);
            assert_eq!(None, *name_delta);
            assert_eq!(Some(r#"{"q":"#.to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[3] {
        LlmStreamEvent::ToolCallChunk { args_delta, .. } => {
            assert_eq!(Some(r#""rust"}"#.to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[4] {
        LlmStreamEvent::Done { stop_reason, .. } => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

// ─── Q29: thinking + 텍스트 ─────────────────────────────────────────

#[tokio::test]
async fn thinking_then_text_yields_thinking_chunk_then_chunk_then_done() {
    // arrange
    let server = start_mock_server().await;
    let body = sse_body(&[
        message_start_evt("msg_think", 30),
        // thinking block.
        (
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "thinking", "thinking": ""}
            }),
        ),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "considering"}
            }),
        ),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "signature_delta", "signature": "abc"}
            }),
        ),
        content_block_stop_evt(0),
        // text block.
        content_block_start_text_evt(1),
        (
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 1,
                "delta": {"type": "text_delta", "text": "answer"}
            }),
        ),
        content_block_stop_evt(1),
        message_delta_evt("end_turn", 12),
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
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert — MessageStart + ThinkingChunk(considering) + ThinkingChunk(sig)
    // + Chunk(answer) + Done.
    assert_eq!(5, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    match &events[1] {
        LlmStreamEvent::ReasoningTraceChunk {
            delta,
            signature_delta,
        } => {
            assert_eq!("considering", delta);
            assert_eq!(None, *signature_delta);
        }
        other => panic!("expected ReasoningTraceChunk(text), got {other:?}"),
    }
    match &events[2] {
        LlmStreamEvent::ReasoningTraceChunk {
            delta,
            signature_delta,
        } => {
            assert_eq!("", delta);
            assert_eq!(Some("abc".to_string()), *signature_delta);
        }
        other => panic!("expected ReasoningTraceChunk(sig), got {other:?}"),
    }
    assert!(matches!(&events[3], LlmStreamEvent::Chunk { delta } if delta == "answer"));
    assert!(matches!(&events[4], LlmStreamEvent::Done { .. }));
}

// ─── auth token: Authorization: Bearer ──────────────────────────────

#[tokio::test]
async fn auth_token_is_sent_as_bearer_without_api_key_header() {
    // arrange — Bearer 헤더가 있을 때만 200. x-api-key 가 같이 가면 안 됨.
    let server = start_mock_server().await;
    let body = sse_body(&[
        message_start_evt("msg_tok", 3),
        content_block_stop_evt(0),
        message_delta_evt("end_turn", 1),
        message_stop_evt(),
    ]);
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;
    let client = fug_llm::anthropic::AnthropicLlmClient::builder()
        .auth_token("test-token")
        .base_url(server.uri())
        .build();
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let received = server.received_requests().await.expect("recording on");
    assert_eq!(1, received.len());
    assert!(!received[0].headers.contains_key("x-api-key"));
}
