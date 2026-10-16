//! θ-2a (FUG-34) — 실 Anthropic + jsonl persister 종합 e2e (Q11).
//!
//! manual gate — `live_anthropic` cargo feature + `ANTHROPIC_API_KEY` env 필요.
//! CI 의 default features build 는 본 모듈 자체 cfg 로 skip → API key / 네트워크
//! 의존 0.
//!
//! 실행:
//! ```bash
//! ANTHROPIC_API_KEY=... cargo test -p fug-loop \
//!     --features live_anthropic --test anthropic_live -- --nocapture
//! ```
//!
//! 시나리오: haiku 1 turn 짧은 텍스트 + JsonlPersister → outcome.extracted 가
//! 비어 있지 않음 + jsonl 파일에 user + assistant 보유. θ-2a 의 3 묶음 (real LLM
//! wiring + Persister 통합 + heavy cleanup) 의 *e2e 통합 회귀*.
//!
//! FUG-46 — test-local `ModelInjectingLlm` wrapper 제거. kernel B2 의
//! `KernelConfig.{model, max_tokens}` 채움 자리로 흡수 — 본 test 는 *직접
//! KernelConfig 진입* + `AnthropicLlmClient` raw 사용.

#![cfg(feature = "live_anthropic")]

use std::env;

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_llm::anthropic::AnthropicLlmClient;
use fug_loop::task::testing::{drain_events_and_outcome, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};
use tempfile::TempDir;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
const HAIKU_MAX_TOKENS: u32 = 64;

#[tokio::test]
async fn live_anthropic_one_turn_persists_user_and_assistant() {
    // arrange — ANTHROPIC_API_KEY env + 임시 jsonl dir + haiku model.
    let api_key = env::var("ANTHROPIC_API_KEY")
        .expect("set ANTHROPIC_API_KEY env to run --features live_anthropic test");
    let llm = AnthropicLlmClient::builder().api_key(api_key).build();

    let tmpdir = TempDir::new().expect("tempdir");
    let session = SessionId("live_anthropic_haiku".into());
    let persister = JsonlPersister::new(tmpdir.path());

    // FUG-48 — `.model().max_tokens()` 편의 chain. haiku 의 token 보수 cap 64
    // (이전 ModelInjectingLlm 의 fallback 자리 정합).
    let idle: IdleTask<NoCustom> = IdleTask::<NoCustom>::builder()
        .llm(llm)
        .clock(MockClock)
        .model(HAIKU_MODEL)
        .max_tokens(HAIKU_MAX_TOKENS)
        .system_prompt("You reply with exactly one short English word.")
        .persister(persister)
        .session_id(session.clone())
        .build_with_persister()
        .await;

    // act
    let active = idle
        .start_with_text("Reply with just the single word: hello")
        .await;
    let (outcome, idle) = drain_events_and_outcome(active).await;
    idle.shutdown().await;

    // assert (1) — extractor 가 final assistant text 추출.
    let extracted = outcome
        .extracted
        .as_ref()
        .expect("live haiku reply yields non-empty assistant text");
    assert!(
        !extracted.trim().is_empty(),
        "extracted assistant text empty. outcome: {:?}",
        outcome,
    );

    // assert (2) — jsonl 에 user + assistant 보유 (drain-before-outcome + shutdown
    // drain 의 *복합 보장*).
    let verify_persister = JsonlPersister::new(tmpdir.path());
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    assert_eq!(2, loaded.len(), "user + assistant = 2 메시지. got: {loaded:?}");
    assert!(matches!(loaded[0].get(), AgentMessage::User(_)));
    assert!(matches!(loaded[1].get(), AgentMessage::Assistant(_)));
}
