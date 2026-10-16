//! wiremock e2e — OpenAI Responses 의 *user multimodal input (image / file)*
//! request body 모양 + streaming text 응답 회귀 (FUG-105).
//!
//! 검증 깊이:
//! - `body_partial_json` 매처로 `input[N].content` 의 image / file part 의
//!   `type` + `image_url` / `file_id` 정확 매칭.
//! - 응답은 기본 text streaming + `response.completed` 로 회귀.

#![cfg(feature = "openai")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, ProviderId};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

/// FUG-105 — image (data URL) + 동반 input_text 가 wire body 의 `input[0].
/// content` 자리 정확한 ContentPart array 로 도달.
#[tokio::test]
async fn user_multimodal_image_input_serializes_to_input_image_part() {
    // arrange — wiremock body matcher 가 input[0].content 의 두 part 모양
    // (input_text + input_image) 매칭. 응답은 기본 text streaming.
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_img"),
        output_text_delta("msg_1", "I see an image."),
        response_completed("resp_img", 12, 6),
    ]);
    let expected_body = serde_json::json!({
        "input": [{
            "type": "message",
            "role": "user",
            "content": [
                {"type": "input_text", "text": "what is this?"},
                {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo="},
            ],
        }],
    });

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .and(header("authorization", "Bearer test-key"))
        .and(body_partial_json(expected_body))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    let payload = serde_json::json!([
        {"type": "input_text", "text": "what is this?"},
        {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo="},
    ])
    .to_string();
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let stream = client.stream(req, &cancel).await;
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert — wiremock body_partial_json 정합 시 200 OK + stream 정상 수신.
    // Chunk 정도만 검증 (image 시나리오 안 핵심은 송신 body 매처).
    assert!(events.iter().any(|e| matches!(
        e,
        LlmStreamEvent::Chunk { delta } if delta == "I see an image."
    )));
}

/// FUG-105 — file_id reference 가 wire body 의 `input_file` part 자리 정확
/// 매칭.
#[tokio::test]
async fn user_multimodal_file_input_serializes_to_input_file_part() {
    // arrange
    let server = MockServer::start().await;
    let body = sse_body(&[
        response_created("resp_file"),
        output_text_delta("msg_1", "Reading PDF."),
        response_completed("resp_file", 8, 4),
    ]);
    let expected_body = serde_json::json!({
        "input": [{
            "type": "message",
            "role": "user",
            "content": [
                {"type": "input_text", "text": "summarize this"},
                {"type": "input_file", "file_id": "file-abc123"},
            ],
        }],
    });

    Mock::given(method("POST"))
        .and(path(ENDPOINT_PATH))
        .and(header("authorization", "Bearer test-key"))
        .and(body_partial_json(expected_body))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    let payload = serde_json::json!([
        {"type": "input_text", "text": "summarize this"},
        {"type": "input_file", "file_id": "file-abc123"},
    ])
    .to_string();
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: payload,
    });

    // act
    let stream = client.stream(req, &cancel).await;
    let events: Vec<LlmStreamEvent> = collect_all(stream)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();

    // assert
    assert!(events.iter().any(|e| matches!(
        e,
        LlmStreamEvent::Chunk { delta } if delta == "Reading PDF."
    )));
}
