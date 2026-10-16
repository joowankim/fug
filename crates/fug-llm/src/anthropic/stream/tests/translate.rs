//! translate 기저 경로 — text + tool + content_block delta + state reset.
//!
//! `MessageStart` (id + input_tokens 시드), `Text/Thinking ContentBlockStart`
//! 의 silent skip + ToolUse reset, `TextDelta`, `ToolUse ContentBlockStart`
//! (name 시드 yield), `InputJsonDelta` (active id 매칭), `ContentBlockStop`
//! / `MessageStop` / `Ping` 의 silent skip 정책, multi-block 순서 정합.

use rstest::rstest;
use serde_json::json;

use super::{fresh_state, message_start_event};
use crate::anthropic::stream::translate;
use crate::anthropic::wire::{
    AssistantContentBlock, ContentBlockDelta, MessageEvent,
};
use fug_kernel::LlmStreamEvent;

// ─── Q12: message_start ─────────────────────────────────────────

#[rstest]
fn q12_message_start_yields_message_start_with_id_and_seeds_input_tokens() {
    // arrange
    let mut state = fresh_state();
    let event = message_start_event("msg_01ABC", 42);

    // act
    let out = translate(&mut state, event);

    // assert — MessageStart yield + state.seed_input_tokens 시드.
    match out {
        Some(Ok(LlmStreamEvent::MessageStart { id })) => assert_eq!("msg_01ABC", id.0),
        other => panic!("expected MessageStart, got {other:?}"),
    }
    assert_eq!(42, state.seed_input_tokens);
}

// ─── Q13: text_delta ────────────────────────────────────────────

#[rstest]
fn q13_content_block_delta_text_delta_yields_chunk() {
    // arrange — state 가 text block 시작 후라고 가정 (block_start 가 set).
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::Text { text: String::new() },
        },
    );

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta {
                text: "Hello".into(),
            },
        },
    );

    // assert
    match out {
        Some(Ok(LlmStreamEvent::Chunk { delta })) => assert_eq!("Hello", delta),
        other => panic!("expected Chunk, got {other:?}"),
    }
}

// ─── Q14: tool_use content_block_start ──────────────────────────

#[rstest]
fn q14_content_block_start_tool_use_yields_tool_call_chunk_with_name_and_seeds_id() {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 1,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_01XYZ".into(),
                name: "search".into(),
                input: json!({}),
            },
        },
    );

    // assert — ToolCallChunk(name=Some, args=None) + state 에 id 저장.
    match out {
        Some(Ok(LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        })) => {
            assert_eq!("toolu_01XYZ", id.0);
            assert_eq!(Some("search".to_string()), name_delta);
            assert_eq!(None, args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    assert_eq!(
        Some("toolu_01XYZ".to_string()),
        state.active_tool_use_id,
    );
}

// ─── Q15: input_json_delta ──────────────────────────────────────

#[rstest]
fn q15_input_json_delta_yields_tool_call_chunk_args_with_current_id() {
    // arrange — tool_use block 시작 후 args delta 도착.
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 1,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_42".into(),
                name: "search".into(),
                input: json!({}),
            },
        },
    );

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 1,
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: r#"{"q":"#.into(),
            },
        },
    );

    // assert
    match out {
        Some(Ok(LlmStreamEvent::ToolCallChunk {
            id,
            name_delta,
            args_delta,
        })) => {
            assert_eq!("toolu_42", id.0);
            assert_eq!(None, name_delta);
            assert_eq!(Some(r#"{"q":"#.to_string()), args_delta);
        }
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
}

// ─── Q19: ping ──────────────────────────────────────────────────

#[rstest]
fn q19_ping_yields_none_and_does_not_mutate_state() {
    // arrange — tool_use block 시작 후 (state.active_tool_use_id = Some).
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_ping".into(),
                name: "f".into(),
                input: json!({}),
            },
        },
    );

    // act
    let out = translate(&mut state, MessageEvent::Ping);

    // assert — yield None + active_tool_use_id 그대로.
    assert!(out.is_none());
    assert_eq!(
        Some("toolu_ping".to_string()),
        state.active_tool_use_id,
    );
}

// ─── Q21: content_block_stop ────────────────────────────────────

#[rstest]
fn q21_content_block_stop_yields_none_and_clears_active_tool_use_id() {
    // arrange — tool_use block 시작 후 stop.
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_z".into(),
                name: "f".into(),
                input: json!({}),
            },
        },
    );

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockStop { index: 0 },
    );

    // assert — yield None + active_tool_use_id reset.
    assert!(out.is_none());
    assert!(state.active_tool_use_id.is_none());
}

// ─── 추가: 정합 시나리오 ────────────────────────────────────────

#[rstest]
fn message_stop_yields_none() {
    // arrange
    let mut state = fresh_state();

    // act
    let out = translate(&mut state, MessageEvent::MessageStop);

    // assert — fug 의 Done 은 message_delta 에서 yield, message_stop 은 skip.
    assert!(out.is_none());
}

#[rstest]
fn content_block_start_text_yields_none_and_clears_tool_use_id() {
    // arrange — 직전 tool_use 가 active 였다가 text block 진입 시 reset.
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_prev".into(),
                name: "f".into(),
                input: json!({}),
            },
        },
    );

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 1,
            content_block: AssistantContentBlock::Text { text: String::new() },
        },
    );

    // assert — yield None + active_tool_use_id reset.
    assert!(out.is_none());
    assert!(state.active_tool_use_id.is_none());
}

#[rstest]
fn content_block_start_thinking_yields_none_and_clears_tool_use_id() {
    // arrange — text/thinking 와 동일 패턴 (block 경계에서 ToolUse reset).
    let mut state = fresh_state();
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_prev".into(),
                name: "f".into(),
                input: json!({}),
            },
        },
    );

    // act
    let out = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 1,
            content_block: AssistantContentBlock::Thinking {
                thinking: String::new(),
                signature: None,
            },
        },
    );

    // assert
    assert!(out.is_none());
    assert!(state.active_tool_use_id.is_none());
}

#[rstest]
fn multi_block_sequence_alternating_text_and_tool_preserves_state() {
    // 시나리오 — text → tool_use → text 3 block 흐름의 state 정합.
    // text 끝에 stop → tool_use 시작 → input_json_delta (id 매칭 검증) →
    // tool_use 끝 → 새 text 시작 → text_delta yield 정합.

    // arrange
    let mut state = fresh_state();
    let _ = translate(&mut state, message_start_event("m", 10));

    // act + assert per step:
    // text block 0
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 0,
            content_block: AssistantContentBlock::Text { text: String::new() },
        },
    );
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "intro ".into() },
        },
    );
    let _ = translate(&mut state, MessageEvent::ContentBlockStop { index: 0 });
    assert!(state.active_tool_use_id.is_none());

    // tool_use block 1
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 1,
            content_block: AssistantContentBlock::ToolUse {
                id: "toolu_a".into(),
                name: "f".into(),
                input: json!({}),
            },
        },
    );
    let args_out = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 1,
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: "{}".into(),
            },
        },
    );
    // 정합: args_out 의 id 가 toolu_a.
    match args_out {
        Some(Ok(LlmStreamEvent::ToolCallChunk { id, .. })) => assert_eq!("toolu_a", id.0),
        other => panic!("expected ToolCallChunk, got {other:?}"),
    }
    let _ = translate(&mut state, MessageEvent::ContentBlockStop { index: 1 });

    // text block 2 — current_block 재시드 후 정상 yield.
    let _ = translate(
        &mut state,
        MessageEvent::ContentBlockStart {
            index: 2,
            content_block: AssistantContentBlock::Text { text: String::new() },
        },
    );
    let final_text = translate(
        &mut state,
        MessageEvent::ContentBlockDelta {
            index: 2,
            delta: ContentBlockDelta::TextDelta { text: "outro".into() },
        },
    );
    match final_text {
        Some(Ok(LlmStreamEvent::Chunk { delta })) => assert_eq!("outro", delta),
        other => panic!("expected Chunk, got {other:?}"),
    }
}
