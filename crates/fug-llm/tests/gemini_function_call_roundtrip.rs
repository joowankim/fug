//! wiremock 위 e2e — Gemini functionCall round-trip 시나리오.
//!
//! 두 FUG-XX 묶음이 *Gemini functionCall wire item 의 round-trip* 의 공통
//! 책임 — id 부재 → 합성 (FUG-88), thoughtSignature 동봉 (FUG-98). 공통
//! 패턴 = mount 응답 + wire id capture.
//!
//! 시나리오:
//! - FUG-88: functionCall id 부재 + ToolResult round-trip
//! - FUG-98: gemini-3.x thoughtSignature round-trip
//!
//! helper (`mount_function_call_no_id_then_stop`,
//! `mount_function_call_with_thought_signature_then_stop`,
//! `tool_result_followup_req`, `wire_call_and_response_ids`,
//! `wire_call_sig_and_response_id`) 는 *이 binary 한정* — 다른 gemini binary
//! 가 사용 부재 → inline 보유.

#![cfg(feature = "gemini")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{LlmMessage, LlmRequest, LlmStopReason};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::gemini::*;

// ─── 시나리오 8: FUG-88 functionCall id 부재 + ToolResult round-trip ───

/// FUG-88 시나리오 8 helper — Gemini 의 실 contract (functionCall.id 부재) 의
/// SSE 응답 mount.
async fn mount_function_call_no_id_then_stop(server: &MockServer) {
    let body = sse_body(&[
        serde_json::json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {"name": "bash", "args": {"command": "ls"}}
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
        .mount(server)
        .await;
}

/// FUG-88 시나리오 8 helper — assistant turn (ToolCall) + user turn (ToolResult)
/// 두 message 가 같은 call_id 를 공유하는 후속 LlmRequest 합성.
///
/// FUG-110 — optional `reasoning_context_sig` 로 ToolCall sibling 의
/// `LlmContent::ReasoningContext { Gemini, sig }` 박음. wire 의 functionCall
/// part 의 thought_signature 에 peek-ahead 매핑.
fn tool_result_followup_req(synthesized_id: &str, reasoning_context_sig: Option<&str>) -> LlmRequest {
    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User { content: "ls".into() });
    let mut content: Vec<fug_types::LlmContent> = vec![fug_types::LlmContent::ToolCall {
        id: fug_types::ToolCallId(synthesized_id.into()),
        name: "bash".into(),
        arguments: r#"{"command":"ls"}"#.into(),
    }];
    if let Some(s) = reasoning_context_sig {
        content.push(fug_types::LlmContent::ReasoningContext {
            provider_tag: fug_types::ProviderId::Gemini,
            opaque_payload: s.into(),
        });
    }
    req.messages.push(LlmMessage::Assistant { content });
    req.messages.push(LlmMessage::ToolResult(fug_types::ToolResult {
        call_id: fug_types::ToolCallId(synthesized_id.into()),
        details: "Cargo.toml\nCargo.lock".into(),
        is_error: false,
    }));
    req
}

/// FUG-88 시나리오 8 helper — wire body 의 assistant turn 의 functionCall.id 와
/// user turn 의 functionResponse.id 추출. tuple `(fc_id, fr_id)` 반환.
fn wire_call_and_response_ids(request_body: &[u8]) -> (String, String) {
    let body_json: serde_json::Value =
        serde_json::from_slice(request_body).expect("json body");
    let contents = body_json
        .get("contents")
        .and_then(|v| v.as_array())
        .expect("contents array");
    assert_eq!(3, contents.len(), "user / model / user(toolResult) 3 turns");
    let fc_id = contents[1]
        .pointer("/parts/0/functionCall/id")
        .and_then(|v| v.as_str())
        .expect("functionCall.id present")
        .to_string();
    let fr_id = contents[2]
        .pointer("/parts/0/functionResponse/id")
        .and_then(|v| v.as_str())
        .expect("functionResponse.id present")
        .to_string();
    (fc_id, fr_id)
}

#[tokio::test]
async fn function_call_without_id_synthesizes_id_and_round_trips_via_tool_result() {
    // FUG-88 (2026-06-02 진단으로 확정) — Gemini 의 실 contract 에서 stream
    // 응답 안 functionCall 에 `id` 필드 *부재*. fug adapter 가 합성 id
    // (`fug_call_N`) 를 발화 → 후속 turn 의 ToolResult 가 wire body 의
    // functionResponse.id 로 round-trip. 합성 id 가 없으면 wire body 에
    // `id: ""` 가 전송되어 Gemini 가 간헐적으로 invalid 거부 (재현:
    // chat_20260602_115922_760a.jsonl 의 *후속 응답 부재* race 양상). 본
    // 시나리오가 race 결함의 wire-level 회귀 봉인.

    // arrange
    let server = MockServer::start().await;
    mount_function_call_no_id_then_stop(&server).await;
    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act 1 — 첫 호출의 stream 수신 + ToolCallChunk 의 합성 id capture.
    let events: Vec<LlmStreamEvent> = collect_all(client.stream(simple_request(), &cancel).await)
        .await
        .into_iter()
        .map(|r| r.expect("ok"))
        .collect();
    let synthesized_id = match events
        .iter()
        .find(|e| matches!(e, LlmStreamEvent::ToolCallChunk { .. }))
        .expect("ToolCallChunk present")
    {
        LlmStreamEvent::ToolCallChunk { id, .. } => id.0.clone(),
        _ => unreachable!(),
    };
    assert!(
        !synthesized_id.is_empty(),
        "fug adapter must synthesize a non-empty id when Gemini omits it",
    );

    // act 2 — 후속 turn (ToolCall + ToolResult, 같은 합성 id 동봉) 송신.
    let followup = tool_result_followup_req(&synthesized_id, None);
    let _ = collect_all(client.stream(followup, &cancel).await).await;

    // assert — wire body 의 functionCall.id + functionResponse.id round-trip.
    let received = server.received_requests().await.expect("requests");
    assert_eq!(2, received.len(), "two POST requests expected");
    let (fc_id, fr_id) = wire_call_and_response_ids(&received[1].body);
    assert_eq!(synthesized_id, fc_id, "ToolCall id round-trips to wire");
    assert_eq!(
        synthesized_id, fr_id,
        "ToolResult call_id round-trips to wire functionResponse.id",
    );
    assert!(
        !fr_id.is_empty(),
        "functionResponse.id must not be empty (race root cause)",
    );
}


// ─── FUG-98: gemini-3.x thoughtSignature round-trip 회귀 ────────

/// FUG-98 — Gemini SSE 응답에 functionCall + thoughtSignature 동봉 mock.
/// gemini-3.x 의 실 응답 모양 재현 — Part 의 sibling field 로 thoughtSignature.
async fn mount_function_call_with_thought_signature_then_stop(
    server: &MockServer,
    sig: &str,
) {
    let body = sse_body(&[
        serde_json::json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "id": "call_3x",
                            "name": "bash",
                            "args": {"command": "ls"},
                        },
                        "thoughtSignature": sig,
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
        .mount(server)
        .await;
}

/// FUG-98 helper — 후속 wire body 의 (functionCall.id, functionCall.thoughtSignature,
/// functionResponse.id) 추출. functionCall sig 부재 시 None.
fn wire_call_sig_and_response_id(
    request_body: &[u8],
) -> (String, Option<String>, String) {
    let body_json: serde_json::Value =
        serde_json::from_slice(request_body).expect("json body");
    let contents = body_json
        .get("contents")
        .and_then(|v| v.as_array())
        .expect("contents array");
    assert_eq!(3, contents.len(), "user / model / user(toolResult) 3 turns");
    let fc_id = contents[1]
        .pointer("/parts/0/functionCall/id")
        .and_then(|v| v.as_str())
        .expect("functionCall.id present")
        .to_string();
    let fc_sig = contents[1]
        .pointer("/parts/0/thoughtSignature")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let fr_id = contents[2]
        .pointer("/parts/0/functionResponse/id")
        .and_then(|v| v.as_str())
        .expect("functionResponse.id present")
        .to_string();
    (fc_id, fc_sig, fr_id)
}

#[tokio::test]
async fn gemini_3_function_call_with_thought_signature_round_trips_in_followup_turn() {
    // FUG-98 — gemini-3.x 의 *required* thoughtSignature round-trip 봉인.
    //
    // stream 단계: Gemini 응답의 functionCall part 의 *sibling* 으로
    // thoughtSignature 동봉 → adapter 가 ToolCallId 안에 `\u{1F}` separator 로
    // raw id + sig encode → `LlmStreamEvent::ToolCallChunk.id` 로 흐름.
    //
    // 후속 turn 단계: 같은 encoded id 가 transcript / LlmContent::ToolCall
    // / LlmMessage::ToolResult 를 통해 다음 LlmRequest 도착 → request build
    // 에서 decode → wire body 의 functionCall.id 가 *raw* + sibling
    // thoughtSignature 가 *원본 sig 그대로*, functionResponse.id 도 *raw*.
    //
    // 본 e2e 회귀가 wire+stream+request 단위 회귀에서 cover 안 되는 *kernel
    // accumulate → transcript → 다음 turn build* 의 전체 path 를 보장.

    // arrange
    let server = MockServer::start().await;
    let original_sig = "sig_blob_v1_abcdef";
    mount_function_call_with_thought_signature_then_stop(&server, original_sig).await;
    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act 1 — 첫 호출에서 stream 수신 + ToolCallChunk 의 encoded id capture.
    let events: Vec<LlmStreamEvent> =
        collect_all(client.stream(simple_request(), &cancel).await)
            .await
            .into_iter()
            .map(|r| r.expect("ok"))
            .collect();
    let raw_id = match events
        .iter()
        .find(|e| matches!(e, LlmStreamEvent::ToolCallChunk { .. }))
        .expect("ToolCallChunk present")
    {
        LlmStreamEvent::ToolCallChunk { id, .. } => id.0.clone(),
        _ => unreachable!(),
    };
    // FUG-110 — ToolCallId 는 *raw id 만* (옛 `\u{1F}` 인코딩 폐기).
    assert_eq!("call_3x", raw_id, "ToolCallChunk.id 는 raw id (no separator)");
    assert!(
        !raw_id.contains('\u{1F}'),
        "ToolCallId must not contain separator (got {raw_id:?})",
    );
    // sig 는 별 `ReasoningContextChunk(Gemini, sig)` event 로 도착.
    let captured_sig = capture_first_gemini_reasoning_context(&events)
        .expect("ReasoningContextChunk(Gemini, sig) present");
    assert_eq!(original_sig, captured_sig);

    // act 2 — 후속 turn (ToolCall + ReasoningContext + ToolResult 박음). transcript
    // = source of truth — 호출자가 직접 LlmContent::ReasoningContext 박음.
    let followup = tool_result_followup_req(&raw_id, Some(&captured_sig));
    let _ = collect_all(client.stream(followup, &cancel).await).await;

    // assert — wire body 의 functionCall.id 는 *raw*, sibling
    // thoughtSignature 는 *원본 sig 그대로*, functionResponse.id 는 *raw*.
    let received = server.received_requests().await.expect("requests");
    assert_eq!(2, received.len(), "two POST requests expected");
    let (fc_id, fc_sig, fr_id) = wire_call_sig_and_response_id(&received[1].body);
    assert_eq!("call_3x", fc_id, "functionCall.id 는 raw id");
    assert_eq!(
        Some(original_sig.to_string()),
        fc_sig,
        "wire functionCall part sibling thoughtSignature 는 원본 sig 그대로 — gemini-3.x INVALID_ARGUMENT 400 차단",
    );
    assert_eq!("call_3x", fr_id, "functionResponse.id 는 raw id");
    assert!(
        !fr_id.contains('\u{1F}'),
        "functionResponse.id must not contain separator",
    );
}
