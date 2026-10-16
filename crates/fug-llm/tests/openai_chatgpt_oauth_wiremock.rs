//! ChatGPT subscription OAuth adapter 의 wiremock e2e (FUG-127).
//!
//! Codex backend endpoint mock 으로 다음 5건 회귀:
//! - Oauth Bearer 토큰 부착 + 1 turn 호출 GREEN.
//! - 추가 헤더 4종 (`OpenAI-Beta` / `originator` / `chatgpt-account-id` /
//!   `User-Agent`) 정합.
//! - endpoint path `/responses` (`/v1` 없음) 정합.
//! - `~/.codex/auth.json` 파일 부재 시 builder error.
//! - JWT exp 미래 → cache hit 흐름 (refresh 진행 0).

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fug_kernel::LlmClient;
use fug_llm::openai::{AuthError, OpenAIResponsesLlmClient};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{collect_all, output_text_delta, response_completed, response_created, sse_body};

/// 미래 exp (2027) JWT — cache hit 흐름 진입.
fn future_jwt() -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":1799999999}"#);
    let signature = URL_SAFE_NO_PAD.encode(b"sig");
    format!("{header}.{payload}.{signature}")
}

/// 정상 schema 의 auth.json 텍스트.
fn well_formed_auth_json(access_jwt: &str) -> String {
    format!(
        r#"{{
          "tokens": {{
            "access_token": "{access_jwt}",
            "refresh_token": "rt-test",
            "account_id": "acc-fug-127"
          }},
          "last_refresh": "2026-06-08T00:00:00Z"
        }}"#
    )
}

/// auth.json 파일을 tempfile 안에 합성.
fn write_auth_json(text: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("auth.json");
    std::fs::write(&path, text).expect("write auth.json");
    (dir, path)
}

#[tokio::test]
async fn oauth_one_turn_call_attaches_bearer_and_codex_headers() {
    // arrange — Codex backend mock + 정상 auth.json.
    let access_jwt = future_jwt();
    let (_dir, auth_path) = write_auth_json(&well_formed_auth_json(&access_jwt));
    let server = MockServer::start().await;
    let sse = sse_body(&[
        response_created("resp-oauth-1"),
        output_text_delta("msg-1", "hello"),
        response_completed("resp-oauth-1", 3, 1),
    ]);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(header("authorization", format!("Bearer {access_jwt}").as_str()))
        .and(header("openai-beta", "responses=experimental"))
        .and(header("originator", "codex_cli_rs"))
        .and(header("chatgpt-account-id", "acc-fug-127"))
        .and(header_exists("user-agent"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse),
        )
        .mount(&server)
        .await;

    let client = OpenAIResponsesLlmClient::builder()
        .base_url(server.uri())
        .oauth(auth_path)
        .expect("Oauth file read")
        .build();

    // act
    let cancel = CancellationToken::new();
    let stream = client.stream(common::simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — 응답 stream 끝까지 yield. 마지막 event 가 Done (RunEnded
    // 정합) 또는 Chunk + Done 시퀀스. 모든 yield 가 Ok.
    assert!(!events.is_empty(), "SSE stream 이벤트 yield");
    assert!(
        events.iter().all(|e| e.is_ok()),
        "헤더 매칭 실패 시 wiremock 이 404 응답 → Transport error. 모든 yield Ok 확인",
    );
}

#[tokio::test]
async fn oauth_endpoint_path_is_responses_without_v1_segment() {
    // arrange — `/responses` 외 path 미응답 (404).
    let access_jwt = future_jwt();
    let (_dir, auth_path) = write_auth_json(&well_formed_auth_json(&access_jwt));
    let server = MockServer::start().await;
    let sse = sse_body(&[
        response_created("resp-path"),
        response_completed("resp-path", 1, 1),
    ]);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse),
        )
        .mount(&server)
        .await;

    let client = OpenAIResponsesLlmClient::builder()
        .base_url(server.uri())
        .oauth(auth_path)
        .expect("Oauth file read")
        .build();

    // act — /v1/responses 진입 시 wiremock 404 → Transport error.
    let cancel = CancellationToken::new();
    let stream = client.stream(common::simple_request(), &cancel).await;
    let events = collect_all(stream).await;

    // assert — 정상 SSE 수신 (path 정합).
    assert!(events.iter().all(|e| e.is_ok()));
}

#[tokio::test]
async fn oauth_builder_fails_on_missing_auth_json() {
    // arrange — 부재 path.
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_path = dir.path().join("absent.json");

    // act — Builder typestate 가 Debug 미구현 → expect_err 미사용,
    // match 로 분기.
    match OpenAIResponsesLlmClient::builder().oauth(auth_path) {
        Ok(_) => panic!("부재 file → AuthError::Read 기대"),
        Err(err) => assert!(matches!(err, AuthError::Read(_))),
    }
}
