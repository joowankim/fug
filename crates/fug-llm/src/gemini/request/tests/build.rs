//! `build()` base path 회귀 — minimal user-only 와 빈 messages.

use fug_types::{LlmMessage, LlmRequest, ThinkingLevel};
use rstest::rstest;

use crate::gemini::wire::Part;

use super::build_ok;

// ─── Minimal / model 분리 ───────────────────────────────────────

#[rstest]
fn minimal_user_only_returns_model_separately_and_no_system_instruction() {
    // arrange
    let mut req = LlmRequest::new("gemini-2.5-flash");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — model 은 BuiltRequest 에, body 에는 부재. systemInstruction
    // 부재 + 단일 user content.
    assert_eq!("gemini-2.5-flash", built.model);
    assert!(built.body.system_instruction.is_none());
    assert_eq!(1, built.body.contents.len());
    let content = &built.body.contents[0];
    assert_eq!(Some("user".into()), content.role);
    assert!(matches!(&content.parts[0], Part::Text { text, .. } if text == "hi"));
    assert!(built.warnings.is_empty());
}

// ─── empty messages ─────────────────────────────────────────────

#[rstest]
fn empty_messages_produces_empty_contents_and_no_system_instruction() {
    // arrange — `Standard` 로 thinking_config None 진입 → *generation_config
    // None* 명제 보존 (다른 generation field 모두 default).
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;

    // act
    let built = build_ok(req);

    // assert
    assert!(built.body.system_instruction.is_none());
    assert!(built.body.contents.is_empty());
    assert!(built.body.tools.is_empty());
    assert!(built.body.generation_config.is_none());
    assert!(built.warnings.is_empty());
}
