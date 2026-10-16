//! wiremock e2e — OpenAI Responses 의 *reasoning items round-trip* 시나리오.
//!
//! FUG-111 의 핵심 round-trip (첫 응답에 reasoning item 도착 → 다음 turn 의
//! wire input array 에 원본 그대로 동봉) 회귀 + FUG-113 의 cross-provider
//! mismatch silent drop 회귀.

#![cfg(feature = "openai")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmContent, LlmMessage, LlmRequest, ProviderId, ToolCallId, ToolResult};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

// ─── 시나리오: reasoning items round-trip (본 task 의 핵심 e2e) ─────

#[tokio::test]
async fn reasoning_items_round_trip_in_followup_turn() {
    // FUG-111 의 핵심 명제 — 첫 호출 응답의 reasoning item 이 *별
    // ReasoningTraceChunk + ReasoningContextChunk* 두 event 로 외부 표면화 →
    // 호출자가 transcript 의 Assistant 안에 `LlmContent::ReasoningContext { OpenAI,
    // opaque_payload }` 박음 → 둘째 호출의 wire input array 에 *id +
    // encrypted_content 그대로* (summary 는 빈 vec) 동봉되어 있음.
    let server = MockServer::start().await;

    // 첫 호출 응답 — output_item.done(reasoning) 에서 summary +
    // encrypted_content 가 *완성된* 상태. Done emit 시점에 store swap.
    let first_body = sse_body(&[
        response_created("resp_1"),
        serde_json::json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {
                "type": "reasoning",
                "id": "rs_xyz",
                "summary": [],
                "encrypted_content": null,
            },
        }),
        serde_json::json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {
                "type": "reasoning",
                "id": "rs_xyz",
                "summary": [{"type": "summary_text", "text": "thinking step"}],
                "encrypted_content": "ENC_PAYLOAD_OPAQUE",
            },
        }),
        output_text_delta("msg_1", "answer"),
        response_completed("resp_1", 5, 5),
    ]);

    // 둘째 호출 응답 — 단순. body 검사가 핵심이라 응답 내용은 minimal.
    let second_body = sse_body(&[
        response_created("resp_2"),
        output_text_delta("msg_2", "ok"),
        response_completed("resp_2", 3, 1),
    ]);

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(first_body.into_bytes(), "text/event-stream"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(second_body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act — 첫 호출: ReasoningTraceChunk + ReasoningContextChunk 캡처.
    let stream = client.stream(simple_request(), &cancel).await;
    let first_events = collect_all(stream).await;
    assert!(
        matches!(first_events.last(), Some(Ok(LlmStreamEvent::Done { .. }))),
        "first turn 의 마지막은 Done",
    );
    let trace_text = first_events
        .iter()
        .find_map(|e| match e {
            Ok(LlmStreamEvent::ReasoningTraceChunk { delta, .. }) => Some(delta.clone()),
            _ => None,
        })
        .expect("ReasoningTraceChunk present");
    assert_eq!("thinking step", trace_text, "summary text newline-joined");
    let captured_payload = first_events
        .iter()
        .find_map(|e| match e {
            Ok(LlmStreamEvent::ReasoningContextChunk {
                provider_tag: fug_types::ProviderId::OpenAI,
                opaque_payload,
            }) => Some(opaque_payload.clone()),
            _ => None,
        })
        .expect("ReasoningContextChunk(OpenAI) present");

    // act — 둘째 호출: Assistant 안 ReasoningContext 직접 박음 (transcript =
    // source of truth).
    let mut second_req = LlmRequest::new(TEST_MODEL);
    second_req.messages.push(LlmMessage::User {
        content: "first user".into(),
    });
    second_req.messages.push(LlmMessage::Assistant {
        content: vec![
            fug_types::LlmContent::Text {
                text: "answer".into(),
            },
            fug_types::LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::OpenAI,
                opaque_payload: captured_payload,
            },
        ],
    });
    second_req.messages.push(LlmMessage::User {
        content: "second user".into(),
    });
    let stream2 = client.stream(second_req, &cancel).await;
    let _ = collect_all(stream2).await;

    // assert — wiremock 가 받은 둘째 request body 의 input array 안에
    // reasoning item (id=rs_xyz, encrypted_content=ENC_PAYLOAD_OPAQUE) 이
    // 원본 그대로 동봉. *마지막 user message 직전* 위치 검증.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    assert_eq!(2, requests.len(), "expected 2 requests");

    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("body JSON");
    let input = body
        .get("input")
        .and_then(|v| v.as_array())
        .expect("input array");

    // reasoning item 의 위치 찾기 — type=reasoning + id=rs_xyz.
    let reasoning_pos = input
        .iter()
        .position(|item| {
            item.get("type").and_then(|t| t.as_str()) == Some("reasoning")
                && item.get("id").and_then(|i| i.as_str()) == Some("rs_xyz")
        })
        .expect("reasoning item 이 wire input 안 존재");

    // 마지막 user message 는 input 의 마지막 항목 — 그 직전 위치에
    // reasoning item.
    let last_user_pos = input
        .iter()
        .rposition(|item| {
            item.get("type").and_then(|t| t.as_str()) == Some("message")
                && item.get("role").and_then(|r| r.as_str()) == Some("user")
        })
        .expect("last user message");
    assert!(
        reasoning_pos < last_user_pos,
        "reasoning item ({reasoning_pos}) 은 마지막 user ({last_user_pos}) 직전",
    );

    // encrypted_content 동봉 검증 — 본 field 가 *round-trip 의 핵심*.
    let reasoning_item = &input[reasoning_pos];
    assert_eq!(
        Some("ENC_PAYLOAD_OPAQUE"),
        reasoning_item
            .get("encrypted_content")
            .and_then(|c| c.as_str()),
        "encrypted_content 가 원본 그대로 동봉",
    );

    // summary 가 *빈 vec* 임을 검증 — FUG-111 D-1 정합. summary text 는 별
    // ReasoningTraceChunk 로 분리 발화되어 opaque_payload 안 보존 부재.
    let summary = reasoning_item
        .get("summary")
        .and_then(|s| s.as_array())
        .expect("summary array");
    assert!(summary.is_empty(), "summary 는 빈 vec — Trace 가 별 stream event 로 분리");

    // include 에 reasoning.encrypted_content 동봉 — 새 응답이 또 encrypted_
    // content 를 받을 수 있게 하는 invariant.
    let include = body
        .get("include")
        .and_then(|v| v.as_array())
        .expect("include array");
    assert!(include
        .iter()
        .any(|v| v.as_str() == Some("reasoning.encrypted_content")));
}

#[tokio::test]
async fn cross_provider_swap_gemini_reasoning_context_is_dropped_in_openai_request() {
    // FUG-113 — cross-provider model swap 시나리오: 옛 Gemini ReasoningContext 가
    // transcript 에 남아 있는 상태에서 OpenAI 로 swap. OpenAI request 빌드 시
    // 그 Gemini ReasoningContext 가 wire input 에 *누설되지 않음*.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_swap"),
        output_text_delta("msg_1", "ok"),
        response_completed("resp_swap", 3, 1),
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

    // arrange — Gemini ReasoningContext 가 박힌 Assistant 메시지.
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![
            fug_types::LlmContent::Text {
                text: "previous answer".into(),
            },
            fug_types::LlmContent::ReasoningContext {
                provider_tag: fug_types::ProviderId::Gemini,
                opaque_payload: "gemini_thought_sig".into(),
            },
        ],
    });
    req.messages.push(LlmMessage::User {
        content: "follow up".into(),
    });

    // act
    let _ = collect_all(client.stream(req, &cancel).await).await;

    // assert — wire input 에 InputItem::Reasoning 이 부재.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    assert_eq!(1, requests.len());
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body JSON");
    let input = body
        .get("input")
        .and_then(|v| v.as_array())
        .expect("input array");
    assert!(
        !input
            .iter()
            .any(|item| item.get("type").and_then(|t| t.as_str()) == Some("reasoning")),
        "Gemini ReasoningContext 가 OpenAI request 에 누설 부재",
    );
}
