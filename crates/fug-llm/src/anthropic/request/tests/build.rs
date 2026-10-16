//! `build()` 의 base path 회귀 — system 정합, message 시퀀스, thinking
//! 매핑, max_tokens 전파, empty 경우.

use fug_types::{LlmMessage, LlmRequest, ThinkingLevel, ToolCallId, ToolResult};
use rstest::rstest;

use super::build_ok;
use crate::anthropic::request::{RequestBuildError, STANDARD_BUDGET_TOKENS, build};
use crate::anthropic::wire::{RequestMessage, ThinkingConfig, UserContent, UserContentBlock};

// ─── Q1: minimal user-only ──────────────────────────────────────

#[rstest]
fn q1_minimal_user_only_maps_model_and_messages_with_no_system() {
    // arrange
    let mut req = LlmRequest::new("claude-opus-4-7");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let body = build_ok(req);

    // assert
    assert_eq!("claude-opus-4-7", body.model);
    assert!(body.system.is_none());
    assert_eq!(1, body.messages.len());
    assert!(matches!(
        &body.messages[0],
        RequestMessage::User { content: UserContent::Text(t) } if t == "hi"
    ));
    assert!(body.stream);
}

// ─── Q2/Q3: leading System ──────────────────────────────────────

#[rstest]
fn q2_leading_system_single_message_extracts_to_top_level_system() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::System {
        content: "be concise".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let body = build_ok(req);

    // assert — system extracted, messages 에는 system 부재.
    assert_eq!(Some("be concise".to_string()), body.system);
    assert_eq!(1, body.messages.len());
    assert!(matches!(&body.messages[0], RequestMessage::User { .. }));
}

#[rstest]
fn q3_leading_system_multi_joins_with_double_newline() {
    // arrange — chat-loop 가 실제로 다중 System 보내진 않지만 일반화.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::System {
        content: "p1".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "p2".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let body = build_ok(req);

    // assert
    assert_eq!(Some("p1\n\np2".to_string()), body.system);
}

// ─── Q4: 중간 System → Err ───────────────────────────────────────

#[rstest]
fn q4_system_after_user_returns_error() {
    // arrange — User 뒤에 System 등장.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "mid".into(),
    });

    // act
    let err = build(req).expect_err("build fails");

    // assert
    assert!(matches!(err, RequestBuildError::SystemMessageNotAtStart));
}

// ─── Q5: 연속 ToolResult 그룹화 ─────────────────────────────────

#[rstest]
fn q5_consecutive_tool_results_group_into_single_user_message() {
    // arrange — assistant 가 3 tool_use, 그 response 3 ToolResult.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::User {
        content: "do it".into(),
    });
    req.messages.push(LlmMessage::Assistant {
        content: vec![fug_types::LlmContent::ToolCall {
            id: ToolCallId("c1".into()),
            name: "f".into(),
            arguments: "{}".into(),
        }],
    });
    for i in 1..=3 {
        req.messages.push(LlmMessage::ToolResult(ToolResult {
            call_id: ToolCallId(format!("c{i}")),
            details: format!("r{i}"),
            is_error: false,
        }));
    }

    // act
    let body = build_ok(req);

    // assert — 마지막 message 가 user blocks (length 3).
    assert_eq!(3, body.messages.len());
    match &body.messages[2] {
        RequestMessage::User {
            content: UserContent::Blocks(blocks),
        } => {
            assert_eq!(3, blocks.len());
            for (i, block) in blocks.iter().enumerate() {
                let expected_id = format!("c{}", i + 1);
                let expected_content = format!("r{}", i + 1);
                assert!(matches!(
                    block,
                    UserContentBlock::ToolResult { tool_use_id, content, is_error: false }
                        if tool_use_id == &expected_id && content == &expected_content
                ));
            }
        }
        other => panic!("expected User Blocks, got {other:?}"),
    }
}

#[rstest]
fn q5b_tool_result_is_error_preserved() {
    // arrange — is_error: true 보존 검증.
    let mut req = LlmRequest::new("m");
    req.messages.push(LlmMessage::ToolResult(ToolResult {
        call_id: ToolCallId("c1".into()),
        details: "boom".into(),
        is_error: true,
    }));

    // act
    let body = build_ok(req);

    // assert
    match &body.messages[0] {
        RequestMessage::User {
            content: UserContent::Blocks(blocks),
        } => {
            assert!(matches!(
                blocks[0],
                UserContentBlock::ToolResult { is_error: true, .. }
            ));
        }
        other => panic!("expected User Blocks, got {other:?}"),
    }
}

// ─── Q7/Q8: thinking option ─────────────────────────────────────

#[rstest]
fn q7_thinking_extended_emits_enabled_with_budget() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Extended {
        budget_tokens: 4096,
    };

    // act
    let body = build_ok(req);

    // assert
    assert!(matches!(
        body.thinking,
        Some(ThinkingConfig::Enabled {
            budget_tokens: 4096
        })
    ));
}

#[rstest]
fn q8_thinking_off_emits_none_so_field_absent() {
    // arrange
    let req = LlmRequest::new("m");
    // default thinking = Off.

    // act
    let body = build_ok(req);

    // assert
    assert!(body.thinking.is_none());
}

#[rstest]
fn q8b_thinking_standard_emits_enabled_with_adapter_default_budget() {
    // arrange
    let mut req = LlmRequest::new("m");
    req.thinking = ThinkingLevel::Standard;

    // act
    let body = build_ok(req);

    // assert — Standard 의 anthropic 매핑은 *adapter default budget*
    // (STANDARD_BUDGET_TOKENS = 1024). caller 가 다른 budget 원하면
    // Extended { budget_tokens } 사용.
    assert!(matches!(
        body.thinking,
        Some(ThinkingConfig::Enabled {
            budget_tokens: STANDARD_BUDGET_TOKENS
        })
    ));
}

// ─── Q11: max_tokens None ───────────────────────────────────────

#[rstest]
fn q11_max_tokens_none_passes_through_as_none() {
    // arrange — caller (mode) 책임 — None 면 Anthropic 측 default
    // 위임 (실제 Anthropic API 는 required, 4xx 받음).
    let req = LlmRequest::new("m");

    // act
    let body = build_ok(req);

    // assert
    assert_eq!(None, body.max_tokens);
}

// ─── 추가: system_prompt + leading System 합쳐짐 ────────────────

#[rstest]
fn system_prompt_and_leading_system_messages_join_in_order() {
    // arrange — LlmRequest.system_prompt 가 맨 앞에 오고, 이어 leading
    // System 들이 append.
    let mut req = LlmRequest::new("m");
    req.system_prompt = Some("BASE".into());
    req.messages.push(LlmMessage::System {
        content: "extra1".into(),
    });
    req.messages.push(LlmMessage::System {
        content: "extra2".into(),
    });
    req.messages.push(LlmMessage::User {
        content: "hi".into(),
    });

    // act
    let body = build_ok(req);

    // assert
    assert_eq!(Some("BASE\n\nextra1\n\nextra2".to_string()), body.system);
}

// ─── 추가: empty messages ───────────────────────────────────────

#[rstest]
fn empty_messages_produces_empty_wire_messages_and_none_system() {
    // arrange
    let req = LlmRequest::new("m");

    // act
    let body = build_ok(req);

    // assert
    assert!(body.system.is_none());
    assert!(body.messages.is_empty());
    assert!(body.tools.is_empty());
    assert!(body.stop_sequences.is_empty());
}

// ─── FUG-105 — UserMultimodal silent drop ──────────────────────────

#[rstest]
fn fug105_user_multimodal_drops_without_emitting_wire_message() {
    // arrange — UserMultimodal { OpenAI, .. } 가 Anthropic build 에 도달.
    // text-only User 가 함께 있으면 정상 변환 보존.
    use fug_types::ProviderId;
    let mut req = LlmRequest::new("claude-opus-4-7");
    req.messages.push(LlmMessage::User {
        content: "first".into(),
    });
    req.messages.push(LlmMessage::UserMultimodal {
        provider_tag: ProviderId::OpenAI,
        opaque_payload: r#"[{"type":"input_text","text":"x"}]"#.into(),
    });
    req.messages.push(LlmMessage::User {
        content: "second".into(),
    });

    // act
    let body = build_ok(req);

    // assert — UserMultimodal entry 부재. text-only 2개만 wire 도달.
    assert_eq!(2, body.messages.len());
    assert!(matches!(
        &body.messages[0],
        RequestMessage::User { content: UserContent::Text(t) } if t == "first"
    ));
    assert!(matches!(
        &body.messages[1],
        RequestMessage::User { content: UserContent::Text(t) } if t == "second"
    ));
}
