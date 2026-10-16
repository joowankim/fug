//! wiremock 위 e2e — gemini text streaming + functionCall atomic delivery
//! 시나리오. FUG-117 으로 `gemini_wiremock.rs` 에서 분리. 시나리오 본문은
//! 변경 부재 — 위치만 이동.
//!
//! 시나리오:
//! - 2: text streaming (Chunk × N + Done)
//! - 3: tool_use (ToolCallChunk atomic + Done(ToolUse))

#![cfg(feature = "gemini")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, LlmStopReason};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::gemini::*;

// ─── 시나리오 2: text streaming ─────────────────────────────────────

#[tokio::test]
async fn text_streaming_yields_message_start_chunks_and_done() {
    // arrange — wiremock 가 SSE body 반환: 3 text chunks + 마지막 final chunk.
    let server = MockServer::start().await;
    let body = sse_body(&[
        text_chunk("Hel", Some("resp_abc")),
        text_chunk("lo, ", None),
        text_chunk("world", None),
        final_chunk("STOP", 10, 5),
    ]);

    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .and(header("x-goog-api-key", "test-key"))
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

    // assert — MessageStart(resp_abc) + Chunk×3 + Done(EndTurn, usage).
    assert_eq!(5, events.len());
    assert!(
        matches!(&events[0], LlmStreamEvent::MessageStart { id } if id.0 == "resp_abc")
    );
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

// ─── 시나리오 3: tool_use ───────────────────────────────────────────

#[tokio::test]
async fn function_call_chunk_yields_tool_call_chunk_atomically_and_done_tool_use() {
    // arrange — functionCall chunk (Gemini 는 atomic delivery — name + args
    // 한 chunk 에) + 마지막 STOP chunk.
    let server = MockServer::start().await;
    let body = sse_body(&[
        serde_json::json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "id": "call_42",
                            "name": "search",
                            "args": {"q": "rust"},
                        }
                    }],
                },
                "index": 0,
            }],
        }),
        final_chunk("STOP", 20, 8),
    ]);

    Mock::given(method("POST"))
        .and(path(endpoint_path()))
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

    // assert — MessageStart + ToolCallChunk(id=call_42, name+args 둘 다 set)
    // + Done(ToolUse). saw_function_call → STOP 이 ToolUse 로 매핑.
    assert_eq!(3, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    match &events[1] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(Some("search".to_string()), *name_delta);
            let args = args_delta.as_deref().expect("args present");
            let parsed: serde_json::Value = serde_json::from_str(args).expect("valid JSON");
            assert_eq!(serde_json::json!({"q": "rust"}), parsed);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    match &events[2] {
        LlmStreamEvent::Done { stop_reason, .. } => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}
