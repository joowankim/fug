//! wiremock 위 e2e — gemini tools wire body 시나리오. FUG-117 으로
//! `gemini_wiremock.rs` 에서 분리. 시나리오 본문은 변경 부재 — 위치만 이동.
//!
//! 시나리오:
//! - 4: 4 default tool (bash/read/write/edit) 호환 — functionDeclarations 4개
//! - 7: schema $ref fallback — invalid tool skip, valid tool 만 wire body 에 포함

#![cfg(feature = "gemini")]
#![allow(unused_imports)]

use fug_kernel::{LlmClient, LlmError, LlmStreamEvent, Tool};
use fug_types::{LlmMessage, LlmRequest};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::gemini::*;

// ─── 시나리오 4: 4 default tool 호환 ────────────────────────────────

#[tokio::test]
async fn four_default_tools_all_included_in_function_declarations_without_warnings() {
    // arrange — fug-tools 의 bash/read/write/edit 4 default tool 등록. 본
    // 검증의 의도: schemars 0.8 산출 schema 가 Gemini OpenAPI 3.0.3 subset
    // 호환 (적어도 $ref 부재) → 모두 functionDeclarations 에 포함.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(
                sse_body(&[final_chunk("STOP", 1, 1)]).into_bytes(),
                "text/event-stream",
            ),
        )
        .mount(&server)
        .await;

    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req.tools.push(fug_tools::bash::BashTool.schema());
    req.tools.push(fug_tools::read::ReadTool.schema());
    req.tools.push(fug_tools::write::WriteTool.schema());
    req.tools.push(fug_tools::edit::EditTool.schema());

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act — stream 까지 소진해야 wiremock 가 received_requests 보장.
    let stream = client.stream(req, &cancel).await;
    let _events = collect_all(stream).await;

    // assert — wiremock 가 받은 request body 검사 — tools[0].functionDeclarations
    // 가 4개 (모두 호환), 이름 정합.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests should be available");
    assert_eq!(1, requests.len(), "expected 1 request");
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body is JSON");
    let decls = body
        .get("tools")
        .and_then(|t| t.as_array())
        .and_then(|arr| arr.first())
        .and_then(|tool| tool.get("functionDeclarations"))
        .and_then(|d| d.as_array())
        .expect("tools[0].functionDeclarations present");
    assert_eq!(4, decls.len(), "all 4 default tools should be compatible");

    let names: Vec<&str> = decls
        .iter()
        .filter_map(|d| d.get("name").and_then(|n| n.as_str()))
        .collect();
    for expected in ["bash", "read", "write", "edit"] {
        assert!(
            names.contains(&expected),
            "expected tool '{expected}' in declarations, got {names:?}",
        );
    }
}

// ─── 시나리오 7: schema $ref fallback ──────────────────────────────

#[tokio::test]
async fn schema_with_ref_skipped_only_valid_tool_in_wire_body() {
    // arrange — $ref 포함 tool + 정상 tool. wiremock 가 200 응답해야 client
    // 가 정상 종료 + received_requests 확인 가능.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(endpoint_path()))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(
                sse_body(&[final_chunk("STOP", 1, 1)]).into_bytes(),
                "text/event-stream",
            ),
        )
        .mount(&server)
        .await;

    let mut req = LlmRequest::new(TEST_MODEL);
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req.tools.push(fug_types::ToolSchema {
        name: "ref_tool".into(),
        description: "broken".into(),
        input_schema: r##"{"$ref":"#/defs/Foo"}"##.into(),
    });
    req.tools.push(fug_types::ToolSchema {
        name: "ok_tool".into(),
        description: "fine".into(),
        input_schema: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
    });

    let client = build_client(&server);
    let cancel = CancellationToken::new();

    // act
    let stream = client.stream(req, &cancel).await;
    let _events = collect_all(stream).await;

    // assert — wire body 의 ok_tool 만 functionDeclarations.
    let requests = server
        .received_requests()
        .await
        .expect("received_requests");
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("body JSON");
    let decls = body
        .get("tools")
        .and_then(|t| t.as_array())
        .and_then(|arr| arr.first())
        .and_then(|tool| tool.get("functionDeclarations"))
        .and_then(|d| d.as_array())
        .expect("functionDeclarations");
    assert_eq!(1, decls.len(), "only valid tool should be present");
    assert_eq!(
        Some("ok_tool"),
        decls[0].get("name").and_then(|n| n.as_str()),
    );
}
