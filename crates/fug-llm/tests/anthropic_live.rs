//! 실 Anthropic API 호출 통합 테스트 — *manual gate*.
//!
//! 실행:
//! ```bash
//! ANTHROPIC_API_KEY=... cargo test -p fug-llm \
//!     --features live_anthropic -- --nocapture
//! ```
//!
//! CI 는 default features (`anthropic` 만) — 본 모듈 자체가 cfg gate 라
//! 컴파일 skip → API key / 네트워크 의존 0.
//!
//! 시나리오 3개 (기획 § QA L1~L3):
//! - L1: 텍스트 1 turn (haiku, 빠르고 저비용)
//! - L2: tool 1 호출 응답 (haiku, tool_use stop_reason 검증)
//! - L3: extended thinking 응답 (opus, thinking 지원 model)

#![cfg(feature = "live_anthropic")]

use std::env;

use fug_kernel::{LlmClient, LlmStreamEvent};
use fug_llm::anthropic::AnthropicLlmClient;
use fug_types::{LlmMessage, LlmRequest, LlmStopReason, ThinkingLevel, ToolSchema};
use futures::stream::StreamExt;
use tokio_util::sync::CancellationToken;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
const OPUS_MODEL: &str = "claude-opus-4-7";

fn api_key() -> String {
    env::var("ANTHROPIC_API_KEY")
        .expect("set ANTHROPIC_API_KEY env var to run live tests")
}

fn build_client() -> AnthropicLlmClient {
    AnthropicLlmClient::builder().api_key(api_key()).build()
}

async fn collect_stream(
    client: &AnthropicLlmClient,
    req: LlmRequest,
) -> Vec<Result<LlmStreamEvent, fug_kernel::LlmError>> {
    let cancel = CancellationToken::new();
    let mut stream = client.stream(req, &cancel).await;
    let mut out = Vec::new();
    while let Some(ev) = stream.next().await {
        out.push(ev);
    }
    out
}

// ─── L1: text ───────────────────────────────────────────────────────

#[tokio::test]
async fn test_live_text_response() {
    // arrange — 짧은 텍스트 prompt.
    let client = build_client();
    let mut req = LlmRequest::new(HAIKU_MODEL);
    req.max_tokens = Some(64);
    req.messages.push(LlmMessage::User {
        content: "Reply with just the single word: hello".into(),
    });

    // act
    let events = collect_stream(&client, req).await;

    // assert — yield 모두 Ok, MessageStart 첫 / Done 마지막 / Chunk ≥ 1.
    for ev in &events {
        assert!(ev.is_ok(), "live API yielded Err: {ev:?}");
    }
    assert!(
        matches!(events.first(), Some(Ok(LlmStreamEvent::MessageStart { .. }))),
        "first event must be MessageStart"
    );
    assert!(
        matches!(events.last(), Some(Ok(LlmStreamEvent::Done { .. }))),
        "last event must be Done"
    );
    let chunk_count = events
        .iter()
        .filter(|e| matches!(e, Ok(LlmStreamEvent::Chunk { .. })))
        .count();
    assert!(chunk_count >= 1, "expected at least one Chunk event");
}

// ─── L2: tool use ───────────────────────────────────────────────────

#[tokio::test]
async fn test_live_tool_use() {
    // arrange — search tool + prompt 가 tool 호출 강제 유도.
    let client = build_client();
    let mut req = LlmRequest::new(HAIKU_MODEL);
    req.max_tokens = Some(256);
    req.messages.push(LlmMessage::User {
        content: "Use the 'search' tool to look up 'rust async'.".into(),
    });
    req.tools.push(ToolSchema {
        name: "search".into(),
        description: "Search the web for the given query.".into(),
        input_schema: r#"{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}"#.into(),
    });

    // act
    let events = collect_stream(&client, req).await;

    // assert — ToolCallChunk(name=Some) 존재 + Done(ToolUse).
    for ev in &events {
        assert!(ev.is_ok(), "live API yielded Err: {ev:?}");
    }
    let has_tool_name = events.iter().any(|e| {
        matches!(
            e,
            Ok(LlmStreamEvent::ToolCallChunk {
                name_delta: Some(_),
                ..
            })
        )
    });
    assert!(has_tool_name, "expected ToolCallChunk with name_delta");

    match events.last() {
        Some(Ok(LlmStreamEvent::Done { stop_reason, .. })) => {
            assert_eq!(LlmStopReason::ToolUse, *stop_reason);
        }
        other => panic!("expected Done(ToolUse), got {other:?}"),
    }
}

// ─── L3: extended thinking ──────────────────────────────────────────

#[tokio::test]
async fn test_live_thinking_extended() {
    // arrange — thinking-capable model + ThinkingLevel::Extended.
    let client = build_client();
    let mut req = LlmRequest::new(OPUS_MODEL);
    // thinking 포함이라 max_tokens 여유. budget_tokens 보다 작으면 안 됨.
    req.max_tokens = Some(4096);
    req.thinking = ThinkingLevel::Extended {
        budget_tokens: 1024,
    };
    req.messages.push(LlmMessage::User {
        content: "What is the smallest prime number greater than 100? Think step by step."
            .into(),
    });

    // act
    let events = collect_stream(&client, req).await;

    // assert — ThinkingChunk ≥ 1 + Chunk ≥ 1 + Done(EndTurn).
    for ev in &events {
        assert!(ev.is_ok(), "live API yielded Err: {ev:?}");
    }
    let has_thinking = events
        .iter()
        .any(|e| matches!(e, Ok(LlmStreamEvent::ReasoningTraceChunk { .. })));
    assert!(
        has_thinking,
        "expected at least one ThinkingChunk event — model may not have streamed thinking content"
    );
    let has_chunk = events
        .iter()
        .any(|e| matches!(e, Ok(LlmStreamEvent::Chunk { .. })));
    assert!(has_chunk, "expected at least one Chunk event (answer text)");

    assert!(
        matches!(events.last(), Some(Ok(LlmStreamEvent::Done { .. }))),
        "last event must be Done"
    );
}
