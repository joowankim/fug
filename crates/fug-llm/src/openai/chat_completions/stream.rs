//! `wire::StreamEvent` (parse 된 SSE event) → `fug_kernel::LlmStreamEvent`
//! 변환 (state machine).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 비정상도 `LlmError::Transport`
//! 데이터화. panic 부재.
//!
//! # state machine outline
//!
//! - 첫 `Chunk` (id 가 `chatcmpl-...`) → `MessageStart { id }` 1회 emit
//!   (`sent_message_start` 가드).
//! - `delta.role` → yield 부재.
//! - `delta.content` → `Chunk { delta: content }` emit.
//! - `delta.tool_calls` → 각 `ToolCallDelta`:
//!   - 첫 등장 (`id + function.name` 동봉) — `state.tool_call_index_meta` 의
//!     `index → (id, name_emitted: false)` 등록. `name_delta` 는 *최초 한 번만*
//!     동봉 (fug-kernel `accumulate_tool_call` 이 push_str 누적이라 매번 동봉
//!     중복 합성).
//!   - 후속 (`function.arguments` 만) — meta lookup 후 `args_delta` 만 동봉.
//!     parallel tool calls 의 *여러 index interleave* 도 자연 처리.
//! - `finish_reason` → `state.finish_reason = Some(LlmStopReason)`. 매핑:
//!   - `"stop"` → `EndTurn`.
//!   - `"tool_calls"` → `ToolUse`.
//!   - `"length"` → `MaxTokens`.
//!   - `"content_filter"` / 알 수 없는 값 → `EndTurn` (방어 흡수).
//! - `usage` chunk → `state.usage = chunk.usage` 보관. 정상 path 에서는 finish
//!   chunk 직후 도착 보장 (`stream_options.include_usage: true`).
//! - `StreamEvent::Done` (`data: [DONE]` sentinel) → `Done { stop_reason, usage }`
//!   1회 emit (`done_emitted` 멱등성 가드). stop_reason 은 보관된 값을 사용,
//!   finish chunk 미도착 시 `saw_tool_calls` 보조 또는 `EndTurn` 방어.

use std::collections::HashMap;

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{LlmStopReason, MessageId, ToolCallId, Usage as FugUsage};

use super::wire::{ChatCompletionChunk, Delta, StreamEvent, ToolCallDelta, Usage as WireUsage};

/// `translate` 호출 사이에 보존되는 누적 상태.
#[derive(Debug, Default)]
pub(super) struct StreamState {
    sent_message_start: bool,
    done_emitted: bool,
    saw_tool_calls: bool,
    finish_reason: Option<LlmStopReason>,
    usage: Option<FugUsage>,
    tool_call_index_meta: HashMap<u32, ToolCallMeta>,
}

#[derive(Debug)]
struct ToolCallMeta {
    id: String,
    name_emitted: bool,
}

/// 한 SSE event → 0..N 개의 `LlmStreamEvent` 변환.
///
/// 반환:
/// - 빈 Vec — yield 부재 (정보 chunk / state-only 변경).
/// - `Ok(event)` 요소 — yield 할 LlmStreamEvent.
/// - `Err(LlmError)` 요소 — yield 후 stream 종료.
pub(super) fn translate(
    state: &mut StreamState,
    event: StreamEvent,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    match event {
        StreamEvent::Chunk(chunk) => on_chunk(state, chunk),
        StreamEvent::Done => on_done(state),
    }
}

fn on_chunk(
    state: &mut StreamState,
    chunk: ChatCompletionChunk,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    let mut out: Vec<Result<LlmStreamEvent, LlmError>> = Vec::new();

    // 첫 chunk 도착 시 MessageStart 1회 발화.
    take_message_start(state, &chunk.id, &mut out);

    for choice in chunk.choices {
        on_choice(state, choice, &mut out);
    }

    // usage chunk — finish chunk 직후 도착 보장 (include_usage:true).
    if let Some(usage) = chunk.usage {
        state.usage = Some(map_usage(usage));
    }

    out
}

fn take_message_start(
    state: &mut StreamState,
    id: &str,
    out: &mut Vec<Result<LlmStreamEvent, LlmError>>,
) {
    if state.sent_message_start {
        return;
    }
    state.sent_message_start = true;
    out.push(Ok(LlmStreamEvent::MessageStart {
        id: MessageId(id.to_string()),
    }));
}

fn on_choice(
    state: &mut StreamState,
    choice: super::wire::Choice,
    out: &mut Vec<Result<LlmStreamEvent, LlmError>>,
) {
    on_delta(state, choice.delta, out);

    if let Some(reason) = choice.finish_reason {
        state.finish_reason = Some(map_finish_reason(&reason));
    }
}

fn on_delta(
    state: &mut StreamState,
    delta: Delta,
    out: &mut Vec<Result<LlmStreamEvent, LlmError>>,
) {
    // delta.role 은 정보용 — yield 하지 않는다.
    let _ = delta.role;

    if let Some(content) = delta.content {
        if !content.is_empty() {
            out.push(Ok(LlmStreamEvent::Chunk { delta: content }));
        }
    }

    if let Some(tool_calls) = delta.tool_calls {
        for tc in tool_calls {
            on_tool_call_delta(state, tc, out);
        }
    }
}

fn on_tool_call_delta(
    state: &mut StreamState,
    tc: ToolCallDelta,
    out: &mut Vec<Result<LlmStreamEvent, LlmError>>,
) {
    state.saw_tool_calls = true;

    // 첫 등장 — id + function.name 동봉. meta 등록.
    if let Some(id) = tc.id.clone() {
        let name = tc
            .function
            .as_ref()
            .and_then(|f| f.name.clone())
            .unwrap_or_default();
        state.tool_call_index_meta.insert(
            tc.index,
            ToolCallMeta {
                id,
                name_emitted: false,
            },
        );
        let _ = name;
    }

    // meta lookup 부재 — 첫 등장 chunk 부재의 *비정상 순서* (방어). 정상
    // path 에서는 첫 등장 시 id 동봉이 보장된다.
    let Some(meta) = state.tool_call_index_meta.get_mut(&tc.index) else {
        return;
    };

    let name_delta = if !meta.name_emitted {
        meta.name_emitted = true;
        tc.function
            .as_ref()
            .and_then(|f| f.name.clone())
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let args_delta = tc
        .function
        .as_ref()
        .and_then(|f| f.arguments.clone())
        .filter(|s| !s.is_empty());

    if name_delta.is_none() && args_delta.is_none() {
        return;
    }

    out.push(Ok(LlmStreamEvent::ToolCallChunk {
        id: ToolCallId(meta.id.clone()),
        name_delta,
        args_delta,
    }));
}

fn on_done(state: &mut StreamState) -> Vec<Result<LlmStreamEvent, LlmError>> {
    if state.done_emitted {
        return Vec::new();
    }
    state.done_emitted = true;
    // finish chunk 미도착 시 — saw_tool_calls 로 보조. 정상 path 에서는
    // 도달하지 않는다 (Chat Completions 가 finish_reason 을 항상 동봉).
    let fallback = if state.saw_tool_calls {
        LlmStopReason::ToolUse
    } else {
        LlmStopReason::EndTurn
    };
    let stop_reason = state.finish_reason.unwrap_or(fallback);
    vec![Ok(LlmStreamEvent::Done {
        stop_reason,
        usage: state.usage,
    })]
}

fn map_finish_reason(raw: &str) -> LlmStopReason {
    match raw {
        "stop" => LlmStopReason::EndTurn,
        "tool_calls" => LlmStopReason::ToolUse,
        "length" => LlmStopReason::MaxTokens,
        // `"content_filter"` 와 그 외 알 수 없는 값은 `EndTurn` 으로 흡수.
        // 별 stop reason (예: `ContentFilter`) 추가는 fug-types 변경 필요라
        // 본 task 범위 외 (FUG-103 기획 § Stream 변환 참조).
        _ => LlmStopReason::EndTurn,
    }
}

fn map_usage(wire: WireUsage) -> FugUsage {
    FugUsage {
        input_tokens: wire.prompt_tokens,
        output_tokens: wire.completion_tokens,
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::super::wire::{ChatCompletionChunk, StreamEvent};
    use super::*;

    fn chunk_from(value: serde_json::Value) -> ChatCompletionChunk {
        serde_json::from_value(value).expect("deserialize ChatCompletionChunk")
    }

    fn run(state: &mut StreamState, events: Vec<StreamEvent>) -> Vec<LlmStreamEvent> {
        let mut out: Vec<LlmStreamEvent> = Vec::new();
        for ev in events {
            for r in translate(state, ev) {
                out.push(r.expect("no transport error"));
            }
        }
        out
    }

    #[rstest]
    fn text_streaming_emits_message_start_then_chunks_then_done_end_turn() {
        // arrange — 4 chunk: role-only → "Hello" → " world" → stop + usage,
        // 그리고 [DONE] sentinel.
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {"role": "assistant"}}],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {"content": "Hello"}}],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {"content": " world"}}],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [],
                "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7},
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        assert_eq!(4, out.len());
        assert!(matches!(
            &out[0],
            LlmStreamEvent::MessageStart { id } if id.0 == "chatcmpl-1",
        ));
        assert!(matches!(
            &out[1],
            LlmStreamEvent::Chunk { delta } if delta == "Hello",
        ));
        assert!(matches!(
            &out[2],
            LlmStreamEvent::Chunk { delta } if delta == " world",
        ));
        match &out[3] {
            LlmStreamEvent::Done { stop_reason, usage } => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
                let u = usage.expect("usage present");
                assert_eq!(5, u.input_tokens);
                assert_eq!(2, u.output_tokens);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn tool_call_streaming_first_chunk_emits_name_delta_only_once() {
        // arrange — 첫 tool_call chunk 에 id + function.name 동봉. ToolCallChunk
        // 의 name_delta = Some(name) (최초 한 번).
        let mut state = StreamState::default();
        let chunk = chunk_from(json!({
            "id": "chatcmpl-1",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": {"name": "search", "arguments": ""},
                    }],
                },
            }],
        }));

        // act
        let out = run(&mut state, vec![StreamEvent::Chunk(chunk)]);

        // assert — MessageStart + ToolCallChunk (name_delta only, args_delta 부재
        // — arguments 가 empty string).
        assert_eq!(2, out.len());
        assert!(matches!(out[0], LlmStreamEvent::MessageStart { .. }));
        match &out[1] {
            LlmStreamEvent::ToolCallChunk {
                id,
                name_delta,
                args_delta,
            } => {
                assert_eq!("call_abc", id.0);
                assert_eq!(Some("search".to_string()), *name_delta);
                assert_eq!(None, *args_delta);
            }
            other => panic!("expected ToolCallChunk, got: {other:?}"),
        }
    }

    #[rstest]
    fn tool_call_streaming_subsequent_chunks_emit_arguments_only() {
        // arrange — 두 chunk: 첫째 (name) + 둘째 (arguments only).
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_abc",
                            "function": {"name": "search", "arguments": ""},
                        }],
                    },
                }],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "function": {"arguments": r#"{"q":"rust"}"#},
                        }],
                    },
                }],
            }))),
        ];

        // act
        let out = run(&mut state, events);

        // assert — MessageStart + 2 ToolCallChunk. 두 번째는 name_delta 부재.
        assert_eq!(3, out.len());
        match &out[2] {
            LlmStreamEvent::ToolCallChunk {
                id,
                name_delta,
                args_delta,
            } => {
                assert_eq!("call_abc", id.0);
                assert_eq!(None, *name_delta);
                assert_eq!(Some(r#"{"q":"rust"}"#.to_string()), *args_delta);
            }
            other => panic!("expected ToolCallChunk, got: {other:?}"),
        }
    }

    #[rstest]
    fn parallel_tool_calls_interleaved_by_index_route_to_separate_meta() {
        // arrange — index 0 + index 1 의 두 tool_call 이 interleave 도착.
        // 각각 별 meta 로 route — id 충돌 부재.
        let mut state = StreamState::default();
        let events = vec![
            // index 0 — 첫 등장 (call_A + name "alpha").
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_A",
                            "function": {"name": "alpha", "arguments": ""},
                        }],
                    },
                }],
            }))),
            // index 1 — 첫 등장 (call_B + name "beta").
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 1,
                            "id": "call_B",
                            "function": {"name": "beta", "arguments": ""},
                        }],
                    },
                }],
            }))),
            // index 0 — args.
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "function": {"arguments": "{\"x\":1}"},
                        }],
                    },
                }],
            }))),
            // index 1 — args.
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 1,
                            "function": {"arguments": "{\"y\":2}"},
                        }],
                    },
                }],
            }))),
        ];

        // act
        let out = run(&mut state, events);

        // assert — MessageStart + 4 ToolCallChunk. id route 정합 — call_A 의
        // arg 가 call_A, call_B 의 arg 가 call_B 로 정렬.
        assert_eq!(5, out.len());
        let chunks: Vec<_> = out
            .iter()
            .filter_map(|e| match e {
                LlmStreamEvent::ToolCallChunk {
                    id,
                    name_delta,
                    args_delta,
                } => Some((id.0.clone(), name_delta.clone(), args_delta.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(4, chunks.len());
        assert_eq!(("call_A".to_string(), Some("alpha".into()), None), chunks[0]);
        assert_eq!(("call_B".to_string(), Some("beta".into()), None), chunks[1]);
        assert_eq!(("call_A".to_string(), None, Some("{\"x\":1}".into())), chunks[2]);
        assert_eq!(("call_B".to_string(), None, Some("{\"y\":2}".into())), chunks[3]);
    }

    #[rstest]
    fn finish_reason_tool_calls_emits_done_tool_use() {
        // arrange — finish chunk: "tool_calls" → Done(ToolUse).
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        let done = out.last().expect("done event");
        match done {
            LlmStreamEvent::Done { stop_reason, .. } => {
                assert_eq!(LlmStopReason::ToolUse, *stop_reason);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn finish_reason_length_emits_done_max_tokens() {
        // arrange — "length" → Done(MaxTokens).
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "length"}],
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        match out.last().expect("done event") {
            LlmStreamEvent::Done { stop_reason, .. } => {
                assert_eq!(LlmStopReason::MaxTokens, *stop_reason);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn finish_reason_content_filter_is_absorbed_into_end_turn() {
        // arrange — "content_filter" → 별 stop reason 부재, EndTurn 흡수.
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "content_filter"}],
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        match out.last().expect("done event") {
            LlmStreamEvent::Done { stop_reason, .. } => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn finish_reason_unknown_value_falls_back_to_end_turn() {
        // arrange — 미지의 finish_reason (방어 분기).
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "some_future_reason"}],
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        match out.last().expect("done event") {
            LlmStreamEvent::Done { stop_reason, .. } => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn done_sentinel_emits_done_with_prior_stop_reason_and_usage() {
        // arrange — finish chunk + usage chunk 의 보관된 값을 Done 에서 사용.
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            }))),
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [],
                "usage": {"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30},
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        match out.last().expect("done event") {
            LlmStreamEvent::Done { stop_reason, usage } => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
                let u = usage.expect("usage present");
                assert_eq!(10, u.input_tokens);
                assert_eq!(20, u.output_tokens);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn usage_chunk_after_finish_populates_done_usage() {
        // arrange — finish_reason 부재한 채 usage 만 도착 후 Done. fallback
        // EndTurn + usage 동봉.
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [],
                "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8},
            }))),
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert
        match out.last().expect("done event") {
            LlmStreamEvent::Done { stop_reason, usage } => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
                let u = usage.expect("usage present");
                assert_eq!(3, u.input_tokens);
                assert_eq!(5, u.output_tokens);
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[rstest]
    fn done_event_idempotent_after_done_marker() {
        // arrange — Done sentinel 두 번 도착. 두 번째는 yield 부재 (멱등성
        // 가드).
        let mut state = StreamState::default();
        let events = vec![
            StreamEvent::Chunk(chunk_from(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            }))),
            StreamEvent::Done,
            StreamEvent::Done,
        ];

        // act
        let out = run(&mut state, events);

        // assert — MessageStart + Done 1회 (두 번째 Done 은 yield 하지 않음).
        assert_eq!(2, out.len());
        assert!(matches!(out[0], LlmStreamEvent::MessageStart { .. }));
        assert!(matches!(out[1], LlmStreamEvent::Done { .. }));
    }

    #[rstest]
    fn tool_call_arguments_without_prior_added_is_dropped_defensively() {
        // arrange — 비정상 순서: 첫 등장 (id + name) 부재한 채 arguments 만
        // 도착. meta lookup 실패 시 silent drop. 정상 path 에서는 도달하지 않는다
        // (OpenAI contract 가 첫 등장 시 id 동봉 보장).
        let mut state = StreamState::default();
        let chunk = chunk_from(json!({
            "id": "chatcmpl-1",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": {"arguments": "{}"},
                    }],
                },
            }],
        }));

        // act
        let out = run(&mut state, vec![StreamEvent::Chunk(chunk)]);

        // assert — MessageStart 만, ToolCallChunk 는 부재 (방어 drop).
        assert_eq!(1, out.len());
        assert!(matches!(out[0], LlmStreamEvent::MessageStart { .. }));
    }
}
