//! wiremock e2e — OpenAI Responses 의 *GPT family 호환* 시나리오 (FUG-104).
//!
//! GPT family (gpt-4o 등) 가 `include: ["reasoning.encrypted_content"]` 를
//! 받으면 HTTP 400 "Encrypted content is not supported with this model" 반환.
//! FUG-104 의 `is_reasoning_capable_model` heuristic 이 send side 에서 include
//! omit + receive side 에서 reasoning OutputItem 부재 path 의 자연 처리를
//! 두 시나리오로 검증.

#![cfg(feature = "openai")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, LlmStopReason};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

// ─── FUG-104: GPT family 호환 ───────────────────────────────────────

/// `gpt-4o` (GPT family) 의 `LlmRequest` — `simple_request()` 와 동일하나
/// 모델 ID 만 교체.
fn gpt_family_request() -> LlmRequest {
    let mut req = LlmRequest::new("gpt-4o");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req
}

#[tokio::test]
async fn text_streaming_with_gpt_family_model_omits_include_in_request_body() {
    // FUG-104 — GPT family 모델은 `include: ["reasoning.encrypted_content"]`
    // 를 받으면 OpenAI 가 HTTP 400 반환. heuristic 이 wire body 에서 본 field
    // 를 omit 하는지 wiremock request body 매칭으로 검증. 응답 자체는
    // 정상 text stream (reasoning item 부재) + EndTurn done.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_gpt"),
        output_text_delta("msg_1", "Hello"),
        response_completed("resp_gpt", 7, 1),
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
    let _ = collect_all(client.stream(gpt_family_request(), &cancel).await).await;

    // assert — wiremock 가 받은 request body 안 `include` field 부재.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    assert_eq!(1, requests.len());
    let req_body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body JSON");
    assert!(
        req_body.get("include").is_none(),
        "GPT family request body 에 include 가 부재해야 함. got: {req_body}",
    );
    // model 확인.
    assert_eq!(
        Some("gpt-4o"),
        req_body.get("model").and_then(|v| v.as_str()),
    );
}

#[tokio::test]
async fn gpt_family_response_without_reasoning_item_yields_no_reasoning_chunks() {
    // FUG-104 — GPT family 응답의 output 에는 reasoning OutputItem 이 부재.
    // 현 stream state machine 이 자연 처리해 ReasoningTrace/Context chunk 가
    // yield 되지 않는지 회귀.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_gpt"),
        output_text_delta("msg_1", "Hi"),
        output_text_delta("msg_1", " there"),
        response_completed("resp_gpt", 5, 2),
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
    let events: Vec<LlmStreamEvent> = collect_all(
        client.stream(gpt_family_request(), &cancel).await,
    )
    .await
    .into_iter()
    .map(|r| r.expect("ok"))
    .collect();

    // assert — MessageStart + Chunk × 2 + Done(EndTurn) 만, reasoning 관련
    // chunk 부재.
    let reasoning_count = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                LlmStreamEvent::ReasoningTraceChunk { .. }
                    | LlmStreamEvent::ReasoningContextChunk { .. },
            )
        })
        .count();
    assert_eq!(0, reasoning_count, "reasoning chunks 부재 기대, events: {events:?}");
    assert_eq!(4, events.len());
    assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
    assert!(matches!(&events[1], LlmStreamEvent::Chunk { delta } if delta == "Hi"));
    assert!(matches!(&events[2], LlmStreamEvent::Chunk { delta } if delta == " there"));
    match &events[3] {
        LlmStreamEvent::Done { stop_reason, .. } => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
        }
        other => panic!("expected Done, got: {other:?}"),
    }
}
