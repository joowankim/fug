//! wiremock 위 e2e — Gemini state machine edge case + cross-provider drop.
//!
//! 두 시나리오의 helper 부재 + single-turn 검증 — book-keeping 묶음:
//! - FUG-94: parts 부재 첫 chunk 회귀 (state machine edge case)
//! - FUG-113: cross-provider swap 의 openai ReasoningContext 누설 부재
//!   (request build path)

#![cfg(feature = "gemini")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, LlmStopReason};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::gemini::*;

// ─── FUG-94: parts 부재 첫 chunk 회귀 ──────────────────────────

#[tokio::test]
async fn stream_with_role_only_first_chunk_completes_successfully() {
    // FUG-94 — Gemini 가 stream 첫 chunk 로 role-only content (parts 부재) 를
    // 보내는 변종 응답. 기존은 wire 의 `parts` required 가 serde *missing
    // field `parts`* 로 reject → client.rs `parse_sse_chunk` 가
    // `LlmError::Transport` 회신 → stream 즉시 종료 (text/final chunk 도착
    // 전 cutoff). 본 회귀: client 가 첫 chunk 를 흡수하고 후속 text + final
    // 까지 정상 traversal 후 EndTurn + usage 회신.
    //
    // 본 시나리오의 *2026-06-04 chat_20260604_..jsonl* 에서 실제 증상 재현
    // (FUG-77 시나리오 5 검증 중 발견).

    let server = MockServer::start().await;
    let body = sse_body(&[
        // chunk 1: role-only (parts 부재) — 본 fix 이전에는 즉시 reject.
        serde_json::json!({
            "candidates": [{
                "content": {"role": "model"},
                "index": 0,
            }],
            "modelVersion": "gemini-2.5-flash",
            "responseId": "rid_role_only",
        }),
        // chunk 2: text.
        text_chunk("hello", None),
        // chunk 3: final.
        final_chunk("STOP", 7, 2),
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
        .map(|r| r.expect("ok — parts 부재 chunk 가 stream 종료 trigger 안 함"))
        .collect();

    // assert — MessageStart(rid_role_only) + Chunk("hello") + Done(EndTurn, usage).
    assert_eq!(3, events.len());
    assert!(
        matches!(&events[0], LlmStreamEvent::MessageStart { id } if id.0 == "rid_role_only"),
        "first chunk synthesizes MessageStart with responseId, even though parts absent",
    );
    assert!(matches!(&events[1], LlmStreamEvent::Chunk { delta } if delta == "hello"));
    match &events[2] {
        LlmStreamEvent::Done { stop_reason, usage } => {
            assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            let u = usage.as_ref().expect("usage present");
            assert_eq!(7, u.input_tokens);
            assert_eq!(2, u.output_tokens);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[tokio::test]
async fn cross_provider_swap_openai_reasoning_context_is_dropped_in_gemini_request() {
    // FUG-113 — cross-provider model swap 시나리오: 옛 OpenAI ReasoningContext 가
    // transcript 에 남아 있는 상태에서 Gemini 로 swap. Gemini request 빌드 시
    // 그 OpenAI ReasoningContext 가 wire body 에 *누설되지 않음* — text part
    // 의 thoughtSignature 에 OpenAI opaque_payload 동봉 부재.
    let server = MockServer::start().await;
    let body = sse_body(&[
        text_chunk("ok", Some("resp_swap")),
        final_chunk("STOP", 3, 1),
    ]);
    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // arrange — OpenAI ReasoningContext 가 박힌 Assistant 메시지.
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
                provider_tag: fug_types::ProviderId::OpenAI,
                opaque_payload: r#"{"id":"rs_x","encrypted_content":"openai_enc"}"#.into(),
            },
        ],
    });
    req.messages.push(LlmMessage::User {
        content: "follow up".into(),
    });

    // act
    let _ = collect_all(client.stream(req, &cancel).await).await;

    // assert — wire body 안 마지막 Assistant turn 의 text part 에
    // thoughtSignature 동봉 부재 (OpenAI opaque_payload 누설 부재).
    let received = server.received_requests().await.expect("requests");
    assert_eq!(1, received.len());
    let body: serde_json::Value =
        serde_json::from_slice(&received[0].body).expect("body JSON");
    let contents = body
        .get("contents")
        .and_then(|v| v.as_array())
        .expect("contents array");
    // contents: [user "q", model "previous answer", user "follow up"] — 3 entry.
    assert_eq!(3, contents.len());
    let text_part = contents[1]
        .pointer("/parts/0")
        .expect("contents[1].parts[0]");
    assert!(
        text_part.get("thoughtSignature").is_none(),
        "OpenAI ReasoningContext 가 Gemini request 로 누설 부재 — thoughtSignature 부재",
    );
}
