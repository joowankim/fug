//! FUG-104 모델 family heuristic + `include: ["reasoning.encrypted_content"]`
//! 분기 회귀. `gpt-` / `chatgpt-` prefix 는 비-reasoning → include omit,
//! 그 외는 reasoning-capable default → include 동봉.

use fug_types::{LlmMessage, LlmRequest};
use rstest::rstest;

use crate::openai::responses::request::is_reasoning_capable_model;

use super::build_ok;

#[rstest]
fn include_field_always_contains_encrypted_content() {
    // FUG-102 — stateless multi-turn 의 필수 조건. 모든 request 의
    // include 에 ["reasoning.encrypted_content"] 자동 동봉.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "q".into(),
    });

    // act
    let built = build_ok(req);

    // assert
    assert_eq!(
        vec!["reasoning.encrypted_content".to_string()],
        built.body.include,
    );
    assert_eq!(Some(false), built.body.store);
    assert_eq!(Some(true), built.body.stream);
}

// ─── FUG-104: GPT family compat (model prefix heuristic) ─────────

#[rstest]
#[case::o1("o1")]
#[case::o1_mini("o1-mini")]
#[case::o3("o3")]
#[case::o3_mini("o3-mini")]
#[case::o4_mini("o4-mini")]
fn is_reasoning_capable_model_returns_true_for_o_series(#[case] model: &str) {
    // arrange + act
    let actual = is_reasoning_capable_model(model);

    // assert — o-series 모델은 reasoning-capable.
    assert!(actual, "expected true for {model}");
}

#[rstest]
#[case::gpt_4("gpt-4")]
#[case::gpt_4o("gpt-4o")]
#[case::gpt_4o_mini("gpt-4o-mini")]
#[case::gpt_4_1("gpt-4.1")]
#[case::gpt_3_5_turbo("gpt-3.5-turbo")]
fn is_reasoning_capable_model_returns_false_for_gpt_prefix(#[case] model: &str) {
    // arrange + act
    let actual = is_reasoning_capable_model(model);

    // assert — gpt-* prefix 는 GPT family (비-reasoning).
    assert!(!actual, "expected false for {model}");
}

#[rstest]
#[case::chatgpt_4o_latest("chatgpt-4o-latest")]
fn is_reasoning_capable_model_returns_false_for_chatgpt_prefix(#[case] model: &str) {
    // arrange + act
    let actual = is_reasoning_capable_model(model);

    // assert — chatgpt-* prefix 도 GPT family.
    assert!(!actual, "expected false for {model}");
}

#[rstest]
#[case::unknown_namespace("unknown/foo")]
#[case::dash_separated("bar-baz")]
#[case::empty_string("")]
#[case::whitespace("   ")]
fn is_reasoning_capable_model_returns_true_for_unknown_prefix_default(
    #[case] model: &str,
) {
    // arrange + act — 알 수 없는 prefix / 빈 문자열 / 공백은 fall-through
    // 로 reasoning-capable default. 보수적 처리.
    let actual = is_reasoning_capable_model(model);

    // assert
    assert!(actual, "expected true (default) for {model:?}");
}

#[rstest]
fn include_field_omitted_for_gpt_family_model() {
    // arrange — `gpt-4o` 모델로 build 호출.
    let mut req = LlmRequest::new("gpt-4o");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — body.include 가 빈 vec → wire 에서 omit.
    assert!(
        built.body.include.is_empty(),
        "expected empty include for GPT family, got: {:?}",
        built.body.include,
    );
}

#[rstest]
fn include_field_present_for_o_series_model() {
    // arrange — `o4-mini` (기존 default). 회귀 검증.
    let mut req = LlmRequest::new("o4-mini");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let built = build_ok(req);

    // assert — body.include 가 `["reasoning.encrypted_content"]` 유지.
    assert_eq!(
        vec!["reasoning.encrypted_content".to_string()],
        built.body.include,
    );
}
