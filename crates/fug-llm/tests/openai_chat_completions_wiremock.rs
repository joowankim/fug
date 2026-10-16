//! wiremock 위 e2e — `OpenAIChatCompletionsLlmClient` 의 HTTP + SSE + cancel +
//! multi-turn round-trip 흐름을 *실 API 없이* 회귀 검증.
//!
//! 시나리오 (기획 § 테스트 전략 § Wiremock e2e):
//! - text streaming (Chunk × N + Done EndTurn)
//! - tool_call streaming (ToolCallChunk × N + Done ToolUse)
//! - parallel tool calls (interleaved index)
//! - assistant content:null + tool_calls round-trip (둘째 turn request body 안)
//! - tool message round-trip (`tool` role + tool_call_id)
//! - HTTP 401 → `LlmError::Transport` + "openai 401" prefix
//! - HTTP 429 → `LlmError::Transport` + status 포함
//! - SSE inner JSON parse 실패 → Transport error + stop
//! - cancel mid-stream → `LlmError::Aborted`
//! - reasoning trace/context silent drop from request body

#![cfg(feature = "openai")]

use std::time::Duration;

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_llm::openai::OpenAIChatCompletionsLlmClient;
use fug_types::{
    LlmContent, LlmMessage, LlmRequest, LlmStopReason, ProviderId, ToolCallId, ToolResult,
};
use futures::stream::StreamExt;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_MODEL: &str = "gpt-4o";

/// `POST /v1/chat/completions` 경로 — wiremock path matcher.
const ENDPOINT_PATH: &str = "/v1/chat/completions";

// ─── helpers ────────────────────────────────────────────────────────

/// OpenAI SSE event 1개 — `data: {json}\n\n`.
fn sse_event(data: serde_json::Value) -> String {
    format!("data: {data}\n\n")
}

/// `data: [DONE]\n\n` sentinel. JSON 이 아니라 raw text.
fn sse_done_marker() -> String {
    "data: [DONE]\n\n".to_string()
}

/// 여러 SSE event 를 1 body 로 concat.
fn sse_body(events: &[serde_json::Value]) -> String {
    events.iter().map(|d| sse_event(d.clone())).collect::<Vec<_>>().concat()
}

/// 1 user-msg 의 minimal `LlmRequest`.
fn simple_request() -> LlmRequest {
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req
}

fn build_client(server: &MockServer) -> OpenAIChatCompletionsLlmClient {
    OpenAIChatCompletionsLlmClient::builder()
        .api_key("test-key")
        .base_url(server.uri())
        .build()
}

/// stream 의 모든 yield 를 끝까지 수집.
async fn collect_all<S>(mut stream: S) -> Vec<Result<LlmStreamEvent, LlmError>>
where
    S: futures::Stream<Item = Result<LlmStreamEvent, LlmError>> + Unpin,
{
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.push(item);
    }
    out
}

/// 한 `chat.completion.chunk` event — `delta` 는 caller 가 지정.
fn chunk_with_delta(id: &str, delta: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta}],
    })
}

/// finish chunk — `delta: {}` + finish_reason.
fn finish_chunk(id: &str, finish_reason: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}],
    })
}

/// usage chunk — choices 빈 vec + usage 동봉.
fn usage_chunk(id: &str, prompt: u32, completion: u32) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": {
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
        },
    })
}

/// SSE body 조립 — JSON chunks 뒤에 `[DONE]` sentinel append.
fn sse_body_with_done(events: &[serde_json::Value]) -> String {
    let mut body = sse_body(events);
    body.push_str(&sse_done_marker());
    body
}

// ─── 시나리오 1: text streaming ─────────────────────────────────────

#[tokio::test]
async fn text_streaming_yields_message_start_chunks_done_end_turn() {
    // arrange — role chunk + 2 content chunks + finish stop + usage + [DONE].
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
        chunk_with_delta("chatcmpl-1", serde_json::json!({"content": "Hello, "})),
        chunk_with_delta("chatcmpl-1", serde_json::json!({"content": "world"})),
        finish_chunk("chatcmpl-1", "stop"),
        usage_chunk("chatcmpl-1", 10, 5),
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

    // assert — MessageStart(chatcmpl-1) + Chunk × 2 + Done(EndTurn, usage).
    assert_eq!(4, events.len());
    assert!(
        matches!(&events[0], LlmStreamEvent::MessageStart { id } if id.0 == "chatcmpl-1"),
    );
    assert!(matches!(&events[1], LlmStreamEvent::Chunk { delta } if delta == "Hello, "));
    assert!(matches!(&events[2], LlmStreamEvent::Chunk { delta } if delta == "world"));
    match &events[3] {
        LlmStreamEvent::Done { stop_reason, usage } => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            let u = usage.as_ref().expect("usage present");
            assert_eq!(10, u.input_tokens);
            assert_eq!(5, u.output_tokens);
        }
        other => panic!("expected Done, got: {other:?}"),
    }
}

// ─── 시나리오 2: tool_call streaming ────────────────────────────────

#[tokio::test]
async fn tool_call_streaming_yields_message_start_tool_call_chunks_done_tool_use() {
    // arrange — role + first tool_call (id+name) + 2 arg chunks + finish
    // tool_calls + usage + [DONE].
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-fc", serde_json::json!({"role": "assistant"})),
        chunk_with_delta(
            "chatcmpl-fc",
            serde_json::json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call_42",
                    "function": {"name": "search", "arguments": ""},
                }],
            }),
        ),
        chunk_with_delta(
            "chatcmpl-fc",
            serde_json::json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {"arguments": "{\"q\""},
                }],
            }),
        ),
        chunk_with_delta(
            "chatcmpl-fc",
            serde_json::json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {"arguments": ":\"rust\"}"},
                }],
            }),
        ),
        finish_chunk("chatcmpl-fc", "tool_calls"),
        usage_chunk("chatcmpl-fc", 20, 8),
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

    // assert — MessageStart + ToolCallChunk × 3 + Done(ToolUse).
    assert_eq!(5, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    // 첫 chunk 의 name + arguments — arguments 가 empty string (
    // skip). name_delta 만 동봉.
    match &events[1] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(Some("search".to_string()), *name_delta);
            assert_eq!(None, *args_delta);
        }
        other => panic!("expected ToolCallChunk, got: {other:?}"),
    }
    // 둘째 chunk — name 부재, args 동봉.
    match &events[2] {
        LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(None, *name_delta);
            assert_eq!(Some("{\"q\"".to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got: {other:?}"),
    }
    match &events[3] {
        LlmStreamEvent::ToolCallChunk {
            id,
            args_delta,
            name_delta,
        } => {
            assert_eq!("call_42", id.0);
            assert_eq!(None, *name_delta);
            assert_eq!(Some(":\"rust\"}".to_string()), *args_delta);
        }
        other => panic!("expected ToolCallChunk, got: {other:?}"),
    }
    match &events[4] {
        LlmStreamEvent::Done { stop_reason, usage } => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
            let u = usage.as_ref().expect("usage present");
            assert_eq!(20, u.input_tokens);
            assert_eq!(8, u.output_tokens);
        }
        other => panic!("expected Done, got: {other:?}"),
    }
}

// ─── 시나리오 3: parallel tool calls ────────────────────────────────

#[tokio::test]
async fn parallel_tool_calls_yield_separate_tool_call_chunks_by_index() {
    // arrange — index 0 + index 1 interleave.
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-par", serde_json::json!({"role": "assistant"})),
        chunk_with_delta(
            "chatcmpl-par",
            serde_json::json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call_A",
                    "function": {"name": "alpha", "arguments": ""},
                }],
            }),
        ),
        chunk_with_delta(
            "chatcmpl-par",
            serde_json::json!({
                "tool_calls": [{
                    "index": 1,
                    "id": "call_B",
                    "function": {"name": "beta", "arguments": ""},
                }],
            }),
        ),
        chunk_with_delta(
            "chatcmpl-par",
            serde_json::json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {"arguments": "{\"x\":1}"},
                }],
            }),
        ),
        chunk_with_delta(
            "chatcmpl-par",
            serde_json::json!({
                "tool_calls": [{
                    "index": 1,
                    "function": {"arguments": "{\"y\":2}"},
                }],
            }),
        ),
        finish_chunk("chatcmpl-par", "tool_calls"),
        usage_chunk("chatcmpl-par", 5, 3),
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

    // assert — ToolCallChunk 의 id route 정합 (call_A / call_B 분리).
    let tc_chunks: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            LlmStreamEvent::ToolCallChunk {
                id,
                name_delta,
                args_delta,
            } => Some((id.0.clone(), name_delta.clone(), args_delta.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(4, tc_chunks.len());
    assert_eq!(("call_A".to_string(), Some("alpha".into()), None), tc_chunks[0]);
    assert_eq!(("call_B".to_string(), Some("beta".into()), None), tc_chunks[1]);
    assert_eq!(("call_A".to_string(), None, Some("{\"x\":1}".into())), tc_chunks[2]);
    assert_eq!(("call_B".to_string(), None, Some("{\"y\":2}".into())), tc_chunks[3]);
}

// ─── 시나리오 4: assistant content:null + tool_calls round-trip ─────

#[tokio::test]
async fn assistant_content_null_with_tool_calls_in_request_body_round_trip() {
    // arrange — 두 turn 시뮬레이션:
    //   1) 첫 turn: 빈 응답 (도구 호출 stop 흉내).
    //   2) 둘째 turn: 첫 turn 의 assistant tool_call 을 transcript 에 박은
    //      후 client.stream 호출 → wiremock 받은 request body 안 assistant
    //      message 의 content: null (또는 부재) + tool_calls 가 *원본
    //      그대로* 동봉 검증.
    let server = MockServer::start().await;
    let first_body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
        finish_chunk("chatcmpl-1", "tool_calls"),
        usage_chunk("chatcmpl-1", 5, 1),
    ]);
    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(first_body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // 첫 turn — drain.
    let _ = collect_all(client.stream(simple_request(), &cancel).await).await;

    // arrange — 둘째 turn 의 LlmRequest. transcript 에 user + assistant
    // (tool_call 박힘) + ToolResult.
    let mut second_req = LlmRequest::new(TEST_MODEL);
    second_req.messages.push(LlmMessage::User {
        content: "search rust".into(),
    });
    second_req.messages.push(LlmMessage::Assistant {
        content: vec![LlmContent::ToolCall {
            id: ToolCallId("call_42".into()),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }],
    });
    second_req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("call_42".into()),
        details: "found".into(),
        is_error: false,
    }));
    second_req.messages.push(LlmMessage::User {
        content: "thanks".into(),
    });

    // act — 둘째 turn 호출 (wiremock 가 같은 mock response 반환).
    let _ = collect_all(client.stream(second_req, &cancel).await).await;

    // assert — wiremock 가 받은 둘째 request body 의 messages 를 검증.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    assert_eq!(2, requests.len());
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("body JSON");
    let messages = body
        .get("messages")
        .and_then(|v| v.as_array())
        .expect("messages array");

    // assistant message 찾기 — content: null 또는 부재 + tool_calls 동봉.
    let assistant = messages
        .iter()
        .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant"))
        .expect("assistant message");
    // content 가 None (skip_serializing_if) 으로 직렬화 부재.
    assert!(
        assistant.get("content").is_none(),
        "content: None 은 직렬화에서 skip (skip_serializing_if). got: {assistant:?}",
    );
    let tool_calls = assistant
        .get("tool_calls")
        .and_then(|v| v.as_array())
        .expect("tool_calls array");
    assert_eq!(1, tool_calls.len());
    assert_eq!(
        serde_json::json!({
            "id": "call_42",
            "type": "function",
            "function": {"name": "search", "arguments": r#"{"q":"rust"}"#},
        }),
        tool_calls[0],
    );
}

// ─── 시나리오 5: tool message round-trip ────────────────────────────

#[tokio::test]
async fn tool_message_in_request_body_has_tool_call_id_and_content() {
    // arrange — ToolResult 가 wire 의 `tool` role + tool_call_id + content 로 변환.
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
        finish_chunk("chatcmpl-1", "stop"),
        usage_chunk("chatcmpl-1", 5, 1),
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

    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "search".into(),
    });
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("call_xyz".into()),
        details: "result body".into(),
        is_error: false,
    }));

    // act
    let _ = collect_all(client.stream(req, &cancel).await).await;

    // assert
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body JSON");
    let messages = body
        .get("messages")
        .and_then(|v| v.as_array())
        .expect("messages array");
    let tool_msg = messages
        .iter()
        .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
        .expect("tool message");
    assert_eq!(
        Some("call_xyz"),
        tool_msg.get("tool_call_id").and_then(|v| v.as_str()),
    );
    assert_eq!(
        Some("result body"),
        tool_msg.get("content").and_then(|v| v.as_str()),
    );
}

// ─── 시나리오 6: HTTP 401 ───────────────────────────────────────────

#[tokio::test]
async fn http_401_returns_transport_error_with_openai_prefix() {
    // arrange — 401 + OpenAI standard error envelope.
    let server = MockServer::start().await;
    let body = serde_json::json!({
        "error": {
            "message": "Invalid API key provided.",
            "type": "invalid_request_error",
            "code": "invalid_api_key",
        },
    });
    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(ResponseTemplate::new(401).set_body_json(body))
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let events = collect_all(client.stream(simple_request(), &cancel).await).await;

    // assert — 단일 Err(Transport) + stream 종료.
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("openai 401"), "msg: {msg}");
            assert!(msg.contains("invalid_request_error"), "msg: {msg}");
            assert!(msg.contains("Invalid API key"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got: {other:?}"),
    }
}

// ─── 시나리오 7: HTTP 429 ───────────────────────────────────────────

#[tokio::test]
async fn http_429_returns_transport_error_with_status() {
    // arrange — 429 rate limit.
    let server = MockServer::start().await;
    let body = serde_json::json!({
        "error": {
            "message": "Rate limit reached.",
            "type": "requests",
        },
    });
    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(ResponseTemplate::new(429).set_body_json(body))
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let events = collect_all(client.stream(simple_request(), &cancel).await).await;

    // assert
    assert_eq!(1, events.len());
    match &events[0] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("openai 429"), "msg: {msg}");
            assert!(msg.contains("Rate limit"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got: {other:?}"),
    }
}

// ─── 시나리오 8: SSE inner JSON parse error ─────────────────────────

#[tokio::test]
async fn sse_inner_json_parse_error_returns_transport_error_and_stops() {
    // arrange — 정상 chunk 1개 + 깨진 JSON 1개. 깨진 JSON 에서 Transport
    // error yield 후 stream 종료.
    let server = MockServer::start().await;
    let mut body = sse_body(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
    ]);
    body.push_str("data: {broken json\n\n");
    body.push_str(&sse_done_marker());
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
    let events = collect_all(client.stream(simple_request(), &cancel).await).await;

    // assert — MessageStart 1개 + Err(Transport) + stream 종료 (후속 [DONE]
    // 도달 부재).
    assert_eq!(2, events.len());
    assert!(matches!(
        &events[0],
        Ok(LlmStreamEvent::MessageStart { .. })
    ));
    match &events[1] {
        Err(LlmError::Transport { msg }) => {
            assert!(msg.contains("sse json parse"), "msg: {msg}");
        }
        other => panic!("expected Err(Transport), got: {other:?}"),
    }
}

// ─── 시나리오 9: cancel mid-stream ──────────────────────────────────

#[tokio::test]
async fn cancel_mid_stream_returns_aborted() {
    // arrange — 첫 chunk (role only) + content delta 1건 yield 직후 cancel.
    // 후속 chunk 에서 Aborted, finish/usage/[DONE] 미도착.
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
        chunk_with_delta("chatcmpl-1", serde_json::json!({"content": "first"})),
        chunk_with_delta("chatcmpl-1", serde_json::json!({"content": "second"})),
        finish_chunk("chatcmpl-1", "stop"),
        usage_chunk("chatcmpl-1", 5, 5),
    ]);
    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(body.into_bytes(), "text/event-stream")
                // 첫 byte 도착 후 *천천히* 흐르게 — cancel 진입 여유.
                .set_delay(Duration::from_millis(50)),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();
    let cancel_inner = cancel.clone();

    // 별 task 에서 한 박자 후 cancel 발동.
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_inner.cancel();
    });

    // act
    let events = collect_all(client.stream(simple_request(), &cancel).await).await;
    let _ = cancel_task.await;

    // assert — Aborted 가 어딘가에 yield 되고 그 이후 stream 종료.
    let aborted_pos = events
        .iter()
        .position(|e| matches!(e, Err(LlmError::Aborted)))
        .expect("Aborted yielded");
    // Aborted 후 yield 부재 (마지막 entry).
    assert_eq!(events.len() - 1, aborted_pos, "Aborted 는 stream 의 마지막 entry");
    // Done 도달 부재.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Ok(LlmStreamEvent::Done { .. }))),
        "Done 에 도달하지 않음 — cancel 으로 종료",
    );
}

// ─── 시나리오 10: reasoning silent drop ─────────────────────────────

#[tokio::test]
async fn reasoning_trace_and_context_in_assistant_are_silently_dropped_from_request_body() {
    // arrange — assistant 안 ReasoningTrace + ReasoningContext (OpenAI +
    // Gemini provider_tag 둘 다) + Text 박힘. wire body 에서 모두 silent
    // drop, text 만 남음.
    let server = MockServer::start().await;
    let body = sse_body_with_done(&[
        chunk_with_delta("chatcmpl-1", serde_json::json!({"role": "assistant"})),
        finish_chunk("chatcmpl-1", "stop"),
        usage_chunk("chatcmpl-1", 5, 1),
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

    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            LlmContent::ReasoningTrace {
                text: "internal thought".into(),
                signature: Some("sig".into()),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: "blob_oai".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Gemini,
                opaque_payload: "blob_gem".into(),
            },
            LlmContent::Text {
                text: "visible answer".into(),
            },
        ],
    });

    // act
    let _ = collect_all(client.stream(req, &cancel).await).await;

    // assert — wire body 의 messages 안에 reasoning 흔적 부재. assistant 의
    // content: "visible answer" 만.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body JSON");
    let body_str = body.to_string();
    assert!(
        !body_str.contains("internal thought"),
        "ReasoningTrace text 가 wire body 에 나타나지 않음. body: {body_str}",
    );
    assert!(
        !body_str.contains("blob_oai"),
        "OpenAI ReasoningContext opaque_payload 가 wire body 에 나타나지 않음. body: {body_str}",
    );
    assert!(
        !body_str.contains("blob_gem"),
        "Gemini ReasoningContext opaque_payload 가 wire body 에 나타나지 않음. body: {body_str}",
    );
    let messages = body
        .get("messages")
        .and_then(|v| v.as_array())
        .expect("messages array");
    let assistant = messages
        .iter()
        .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant"))
        .expect("assistant message");
    assert_eq!(
        Some("visible answer"),
        assistant.get("content").and_then(|v| v.as_str()),
    );
}
