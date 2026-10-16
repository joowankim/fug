//! `wire::StreamEvent` (SSE event) → `fug_kernel::LlmStreamEvent` 변환
//! (state machine).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 비정상도 `LlmError::Transport`
//! 데이터화. panic 부재.
//!
//! # state machine outline
//!
//! - `response.created` 의 첫 도착 → `MessageStart { id: response.id }` 1회 emit
//!   (`sent_message_start` flag 전이).
//! - `response.output_item.added` 안 `function_call` item → `function_call_meta`
//!   에 (item_id → call_id + name) 등록. 후속 `function_call_arguments.delta`
//!   는 본 매핑으로 `ToolCallChunk` 변환. *첫* delta 에만 `name_delta` 동봉
//!   (fug-kernel 의 `accumulate_tool_call` 이 `name_delta` 를 `push_str` 으로
//!   누적하기 때문 — 매 delta 동봉 시 name 이 중복 합성됨).
//! - `response.output_item.added` 안 `reasoning` item → yield 부재. 본 시점
//!   summary / encrypted_content 가 *초기 상태* (보통 비어 있음).
//! - `response.output_item.done` 안 `reasoning` item → `state.reasoning_items`
//!   에 push. 본 시점에 summary / encrypted_content 완성.
//! - `response.output_text.delta` → `Chunk { delta }`.
//! - `response.completed` → `Done { stop_reason, usage }` 1회 emit
//!   (`done_emitted` 멱등성 guard). `saw_function_call` flag 가 stop_reason
//!   분기 (ToolUse vs EndTurn).
//! - `response.failed` / `error` → `Err(LlmError::Transport)`.

use std::collections::HashMap;

use fug_kernel::{LlmError, LlmStreamEvent};
use fug_types::{LlmStopReason, MessageId, ProviderId, ToolCallId, Usage as FugUsage};

use super::wire::{OutputItem, ResponseObject, StreamEvent, SummaryPart, Usage as WireUsage};

/// `translate` 호출 사이에 보존되는 누적 상태.
///
/// - `sent_message_start` — MessageStart 합성 1회 guard.
/// - `done_emitted` — Done 1회 guard. `response.completed` 의 *재발화*
///   (이론상 부재) 에 대비한 방어.
/// - `saw_function_call` — Done 의 stop_reason 분기 (ToolUse vs EndTurn).
///   `response.output_item.added` 가 function_call item 일 때 set.
/// - `function_call_meta` — output_item.added 시점에 도착한 (item_id →
///   call_id + name) 매핑. 후속 function_call_arguments.delta 가 본 매핑
///   으로 ToolCallChunk 합성. `name_emitted` 가 첫 delta 한정으로 name
///   동봉을 제어.
///
/// FUG-111 — reasoning item 의 summary + encrypted_content 는 *각각*
/// `LlmStreamEvent::ReasoningTraceChunk` / `ReasoningContextChunk` 별 event 로
/// 외부 표면화 (`on_output_item_done`). 옛 `reasoning_items: Vec<OutputItem>`
/// state + client store swap 흐름은 폐기 (transcript = source of truth).
#[derive(Debug, Default)]
pub(super) struct StreamState {
    sent_message_start: bool,
    done_emitted: bool,
    saw_function_call: bool,
    function_call_meta: HashMap<String, FunctionCallMeta>,
}

#[derive(Debug)]
struct FunctionCallMeta {
    call_id: String,
    name: String,
    name_emitted: bool,
}

/// 한 SSE event → 0..N 개의 `LlmStreamEvent` 변환.
///
/// 반환:
/// - 빈 Vec — yield 부재 (정보 이벤트 / done 신호 / state-only 변경).
/// - `Ok(event)` 요소 — yield 할 LlmStreamEvent.
/// - `Err(LlmError)` 요소 — yield 후 stream 종료 (`response.failed` / `error`).
pub(super) fn translate(
    state: &mut StreamState,
    event: StreamEvent,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    match event {
        StreamEvent::ResponseCreated { response } => take_message_start(state, response),
        StreamEvent::ResponseInProgress {}
        | StreamEvent::ContentPartAdded {}
        | StreamEvent::ContentPartDone {}
        | StreamEvent::OutputTextDone {}
        | StreamEvent::FunctionCallArgumentsDone {} => Vec::new(),
        StreamEvent::OutputItemAdded { item, .. } => {
            on_output_item_added(state, item);
            Vec::new()
        }
        StreamEvent::OutputItemDone { item, .. } => on_output_item_done(item),
        StreamEvent::OutputTextDelta { delta, .. } => {
            vec![Ok(LlmStreamEvent::Chunk { delta })]
        }
        StreamEvent::FunctionCallArgumentsDelta { item_id, delta, .. } => {
            on_function_call_arguments_delta(state, item_id, delta)
        }
        StreamEvent::ResponseCompleted { response } => take_done(state, response),
        StreamEvent::ResponseFailed { response } => {
            vec![Err(LlmError::Transport {
                msg: format!(
                    "openai response.failed (id={}, status={})",
                    response.id,
                    response.status.as_deref().unwrap_or("unknown"),
                ),
            })]
        }
        StreamEvent::Error { message, code } => {
            let msg = match code {
                Some(c) => format!("openai error ({c}): {message}"),
                None => format!("openai error: {message}"),
            };
            vec![Err(LlmError::Transport { msg })]
        }
    }
}

fn take_message_start(
    state: &mut StreamState,
    response: ResponseObject,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    if state.sent_message_start {
        return Vec::new();
    }
    state.sent_message_start = true;
    vec![Ok(LlmStreamEvent::MessageStart {
        id: MessageId(response.id),
    })]
}

fn on_output_item_added(state: &mut StreamState, item: OutputItem) {
    match item {
        OutputItem::FunctionCall {
            id,
            call_id,
            name,
            arguments: _,
        } => {
            state.saw_function_call = true;
            state.function_call_meta.insert(
                id,
                FunctionCallMeta {
                    call_id,
                    name,
                    name_emitted: false,
                },
            );
        }
        OutputItem::Message { .. } | OutputItem::Reasoning { .. } => {
            // yield 부재 — 후속 delta / done 에서 처리.
        }
    }
}

/// FUG-111 — `OutputItem::Reasoning` 의 `summary` + `encrypted_content` 를 각각
/// `LlmStreamEvent::ReasoningTraceChunk` (summary newline join) +
/// `LlmStreamEvent::ReasoningContextChunk { OpenAI, json({id, encrypted_content}) }`
/// 별 event 로 분리 발화. summary 비어 있으면 Trace 무발화, encrypted_content
/// 부재면 Context 무발화 (둘 다 부재면 무발화).
fn on_output_item_done(item: OutputItem) -> Vec<Result<LlmStreamEvent, LlmError>> {
    let OutputItem::Reasoning {
        id,
        summary,
        encrypted_content,
    } = item
    else {
        return Vec::new();
    };
    let mut out: Vec<Result<LlmStreamEvent, LlmError>> = Vec::new();
    let trace_text = summary
        .iter()
        .map(|SummaryPart::SummaryText { text }| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if !trace_text.is_empty() {
        out.push(Ok(LlmStreamEvent::ReasoningTraceChunk {
            delta: trace_text,
            signature_delta: None,
        }));
    }
    if let Some(ec) = encrypted_content {
        let payload =
            serde_json::json!({"id": id, "encrypted_content": ec}).to_string();
        out.push(Ok(LlmStreamEvent::ReasoningContextChunk {
            provider_tag: ProviderId::OpenAI,
            opaque_payload: payload,
        }));
    }
    out
}

fn on_function_call_arguments_delta(
    state: &mut StreamState,
    item_id: String,
    delta: String,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    // output_item.added 의 *부재* 상황 (예: 비정상 순서) — 방어적 skip.
    // OpenAI contract 에서는 added 가 항상 delta 보다 먼저 도착하므로 정상
    // path 에서는 도달 불가.
    let Some(meta) = state.function_call_meta.get_mut(&item_id) else {
        return Vec::new();
    };
    let name_delta = if meta.name_emitted {
        None
    } else {
        meta.name_emitted = true;
        Some(meta.name.clone())
    };
    vec![Ok(LlmStreamEvent::ToolCallChunk {
        id: ToolCallId(meta.call_id.clone()),
        name_delta,
        args_delta: Some(delta),
    })]
}

fn take_done(
    state: &mut StreamState,
    response: ResponseObject,
) -> Vec<Result<LlmStreamEvent, LlmError>> {
    if state.done_emitted {
        return Vec::new();
    }
    state.done_emitted = true;
    let stop_reason = if state.saw_function_call {
        LlmStopReason::ToolUse
    } else {
        LlmStopReason::EndTurn
    };
    vec![Ok(LlmStreamEvent::Done {
        stop_reason,
        usage: response.usage.map(wire_usage_to_fug),
    })]
}

fn wire_usage_to_fug(u: WireUsage) -> FugUsage {
    FugUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn response_with_id(id: &str) -> ResponseObject {
        serde_json::from_value(json!({
            "id": id,
            "status": "completed",
            "output": [],
        }))
        .expect("response deserialize")
    }

    fn response_with_usage(id: &str, in_t: u32, out_t: u32) -> ResponseObject {
        serde_json::from_value(json!({
            "id": id,
            "status": "completed",
            "output": [],
            "usage": {
                "input_tokens": in_t,
                "output_tokens": out_t,
                "total_tokens": in_t + out_t,
            },
        }))
        .expect("response deserialize")
    }

    #[test]
    fn response_created_synthesizes_message_start_with_response_id() {
        // arrange
        let mut state = StreamState::default();

        // act
        let events = translate(
            &mut state,
            StreamEvent::ResponseCreated {
                response: response_with_id("resp_abc123"),
            },
        );

        // assert — 첫 event = MessageStart 1회.
        assert_eq!(1, events.len());
        match &events[0] {
            Ok(LlmStreamEvent::MessageStart { id }) => {
                assert_eq!("resp_abc123", id.0);
            }
            other => panic!("expected MessageStart, got: {other:?}"),
        }
        assert!(state.sent_message_start);

        // act — 두 번째 ResponseCreated (이론상 부재) → yield 부재 (멱등).
        let events_2 = translate(
            &mut state,
            StreamEvent::ResponseCreated {
                response: response_with_id("resp_xyz"),
            },
        );
        assert!(events_2.is_empty());
    }

    #[test]
    fn output_text_delta_yields_chunk_with_delta() {
        // arrange
        let mut state = StreamState::default();

        // act
        let events = translate(
            &mut state,
            StreamEvent::OutputTextDelta {
                item_id: "msg_1".into(),
                output_index: 0,
                delta: "Hello".into(),
            },
        );

        // assert — Chunk delta 동치.
        assert_eq!(1, events.len());
        assert!(matches!(
            &events[0],
            Ok(LlmStreamEvent::Chunk { delta }) if delta == "Hello"
        ));
    }

    #[test]
    fn output_item_added_function_call_records_name_then_arguments_delta_yields_tool_call_chunk() {
        // arrange — output_item.added(function_call) 에서 name + call_id 등록.
        let mut state = StreamState::default();
        let added = StreamEvent::OutputItemAdded {
            output_index: 0,
            item: OutputItem::FunctionCall {
                id: "fc_item_1".into(),
                call_id: "call_abc".into(),
                name: "search".into(),
                arguments: String::new(),
            },
        };
        let added_events = translate(&mut state, added);
        // assert — added 는 yield 부재 + state flag 전이.
        assert!(added_events.is_empty());
        assert!(state.saw_function_call);
        assert!(state.function_call_meta.contains_key("fc_item_1"));

        // act — 첫 args delta 는 name_delta 동봉 + args_delta 동봉.
        let first = translate(
            &mut state,
            StreamEvent::FunctionCallArgumentsDelta {
                item_id: "fc_item_1".into(),
                output_index: 0,
                delta: "{\"q\"".into(),
            },
        );
        assert_eq!(1, first.len());
        match &first[0] {
            Ok(LlmStreamEvent::ToolCallChunk {
                id,
                name_delta,
                args_delta,
            }) => {
                assert_eq!("call_abc", id.0);
                assert_eq!(Some("search"), name_delta.as_deref());
                assert_eq!(Some("{\"q\""), args_delta.as_deref());
            }
            other => panic!("expected ToolCallChunk, got: {other:?}"),
        }

        // act — 둘째 args delta 는 name_delta 부재 (kernel 의 push_str 중복
        // 합성 회피).
        let second = translate(
            &mut state,
            StreamEvent::FunctionCallArgumentsDelta {
                item_id: "fc_item_1".into(),
                output_index: 0,
                delta: ":\"rust\"}".into(),
            },
        );
        assert_eq!(1, second.len());
        match &second[0] {
            Ok(LlmStreamEvent::ToolCallChunk {
                id,
                name_delta,
                args_delta,
            }) => {
                assert_eq!("call_abc", id.0);
                assert_eq!(&None, name_delta);
                assert_eq!(Some(":\"rust\"}"), args_delta.as_deref());
            }
            other => panic!("expected ToolCallChunk, got: {other:?}"),
        }
    }

    #[test]
    fn output_item_done_reasoning_with_empty_summary_emits_only_context_chunk() {
        // FUG-111 D-6 — summary 비어 있으면 ReasoningTraceChunk 무발화,
        // ReasoningContextChunk 만 발화.
        let mut state = StreamState::default();
        let item: OutputItem = serde_json::from_value(json!({
            "type": "reasoning",
            "id": "rs_no_summary",
            "summary": [],
            "encrypted_content": "ENC_ONLY",
        }))
        .expect("reasoning item deserialize");

        // act
        let events = translate(
            &mut state,
            StreamEvent::OutputItemDone {
                output_index: 0,
                item,
            },
        );

        // assert — 1 event (Context 만).
        assert_eq!(1, events.len());
        match &events[0] {
            Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, .. }) => {
                assert_eq!(ProviderId::OpenAI, *provider_tag);
            }
            other => panic!("expected ReasoningContextChunk, got {other:?}"),
        }
    }

    #[test]
    fn output_item_done_reasoning_with_no_encrypted_content_emits_only_trace_chunk() {
        // FUG-111 D-6 — encrypted_content 부재이면 ReasoningContextChunk 무발화,
        // ReasoningTraceChunk 만 발화.
        let mut state = StreamState::default();
        let item: OutputItem = serde_json::from_value(json!({
            "type": "reasoning",
            "id": "rs_no_enc",
            "summary": [{"type": "summary_text", "text": "trace only"}],
            "encrypted_content": null,
        }))
        .expect("reasoning item deserialize");

        // act
        let events = translate(
            &mut state,
            StreamEvent::OutputItemDone {
                output_index: 0,
                item,
            },
        );

        // assert — 1 event (Trace 만).
        assert_eq!(1, events.len());
        match &events[0] {
            Ok(LlmStreamEvent::ReasoningTraceChunk { delta, .. }) => {
                assert_eq!("trace only", delta);
            }
            other => panic!("expected ReasoningTraceChunk, got {other:?}"),
        }
    }

    #[test]
    fn output_item_done_reasoning_with_both_empty_emits_nothing() {
        // FUG-111 D-6 — summary + encrypted_content 둘 다 부재면 두 event 모두
        // 무발화.
        let mut state = StreamState::default();
        let item: OutputItem = serde_json::from_value(json!({
            "type": "reasoning",
            "id": "rs_empty",
            "summary": [],
            "encrypted_content": null,
        }))
        .expect("reasoning item deserialize");

        // act
        let events = translate(
            &mut state,
            StreamEvent::OutputItemDone {
                output_index: 0,
                item,
            },
        );

        // assert — 0 event.
        assert!(events.is_empty(), "Trace + Context 둘 다 무발화");
    }

    #[test]
    fn output_item_done_function_call_yields_nothing() {
        // FUG-111 — non-Reasoning OutputItem variant 가 done 에 도달 시 silent
        // skip. function_call 의 *완성 시점* 은 별 path (FunctionCallArgumentsDelta)
        // 에서 처리되므로 본 곳에서는 yield 부재.
        let mut state = StreamState::default();
        let item = OutputItem::FunctionCall {
            id: "fc_1".into(),
            call_id: "call_1".into(),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        };

        // act
        let events = translate(
            &mut state,
            StreamEvent::OutputItemDone {
                output_index: 0,
                item,
            },
        );

        // assert — 0 event.
        assert!(events.is_empty(), "non-Reasoning variant 는 yield 부재");
    }

    #[test]
    fn output_item_added_reasoning_yields_nothing_then_done_emits_trace_and_context_events() {
        // arrange
        let mut state = StreamState::default();

        // act — added(reasoning) 은 yield 부재 (FUG-111 도 그대로).
        let added_events = translate(
            &mut state,
            StreamEvent::OutputItemAdded {
                output_index: 0,
                item: OutputItem::Reasoning {
                    id: "rs_1".into(),
                    summary: vec![],
                    encrypted_content: None,
                },
            },
        );
        assert!(added_events.is_empty());

        // act — done(reasoning) 은 *완성된* item → 두 event 분리 발화
        // (ReasoningTraceChunk + ReasoningContextChunk).
        let done_item: OutputItem = serde_json::from_value(json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "thinking..."}],
            "encrypted_content": "ENC_PAYLOAD",
        }))
        .expect("reasoning item deserialize");

        let done_events = translate(
            &mut state,
            StreamEvent::OutputItemDone {
                output_index: 0,
                item: done_item,
            },
        );

        // assert — 두 event (Trace 먼저, Context 다음).
        assert_eq!(2, done_events.len());
        match &done_events[0] {
            Ok(LlmStreamEvent::ReasoningTraceChunk { delta, signature_delta }) => {
                assert_eq!("thinking...", delta);
                assert_eq!(None, *signature_delta);
            }
            other => panic!("expected ReasoningTraceChunk, got {other:?}"),
        }
        match &done_events[1] {
            Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) => {
                assert_eq!(ProviderId::OpenAI, *provider_tag);
                // opaque_payload = `{"id": "rs_1", "encrypted_content": "ENC_PAYLOAD"}` JSON
                let parsed: serde_json::Value = serde_json::from_str(opaque_payload)
                    .expect("opaque_payload is JSON");
                assert_eq!("rs_1", parsed["id"].as_str().unwrap());
                assert_eq!("ENC_PAYLOAD", parsed["encrypted_content"].as_str().unwrap());
            }
            other => panic!("expected ReasoningContextChunk, got {other:?}"),
        }
    }

    #[test]
    fn response_completed_emits_done_with_usage_and_endturn_when_no_function_call() {
        // arrange — saw_function_call 부재 → EndTurn 분기.
        let mut state = StreamState::default();

        // act
        let events = translate(
            &mut state,
            StreamEvent::ResponseCompleted {
                response: response_with_usage("resp_1", 100, 42),
            },
        );

        // assert
        assert_eq!(1, events.len());
        match &events[0] {
            Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
                assert_eq!(LlmStopReason::EndTurn, *stop_reason);
                assert_eq!(
                    Some(&FugUsage {
                        input_tokens: 100,
                        output_tokens: 42
                    }),
                    usage.as_ref(),
                );
            }
            other => panic!("expected Done, got: {other:?}"),
        }
        assert!(state.done_emitted);

        // 둘째 호출 → 멱등 (yield 부재).
        let events_2 = translate(
            &mut state,
            StreamEvent::ResponseCompleted {
                response: response_with_usage("resp_1", 0, 0),
            },
        );
        assert!(events_2.is_empty());
    }

    #[test]
    fn response_completed_emits_done_with_tooluse_when_function_call_seen() {
        // arrange — function_call item 으로 saw_function_call set.
        let mut state = StreamState::default();
        translate(
            &mut state,
            StreamEvent::OutputItemAdded {
                output_index: 0,
                item: OutputItem::FunctionCall {
                    id: "fc_1".into(),
                    call_id: "call_1".into(),
                    name: "echo".into(),
                    arguments: String::new(),
                },
            },
        );

        // act
        let events = translate(
            &mut state,
            StreamEvent::ResponseCompleted {
                response: response_with_id("resp_2"),
            },
        );

        // assert — ToolUse 분기.
        assert_eq!(1, events.len());
        match &events[0] {
            Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
                assert_eq!(LlmStopReason::ToolUse, *stop_reason);
                assert!(usage.is_none());
            }
            other => panic!("expected Done, got: {other:?}"),
        }
    }

    #[test]
    fn response_failed_yields_transport_error_with_id_and_status() {
        // arrange
        let mut state = StreamState::default();
        let failed: ResponseObject = serde_json::from_value(json!({
            "id": "resp_bad",
            "status": "failed",
            "output": [],
        }))
        .expect("response deserialize");

        // act
        let events = translate(&mut state, StreamEvent::ResponseFailed { response: failed });

        // assert
        assert_eq!(1, events.len());
        match &events[0] {
            Err(LlmError::Transport { msg }) => {
                assert!(msg.contains("resp_bad"));
                assert!(msg.contains("failed"));
            }
            other => panic!("expected Err(Transport), got: {other:?}"),
        }
    }

    #[test]
    fn error_event_yields_transport_error_with_code() {
        // arrange
        let mut state = StreamState::default();

        // act — code Some
        let events = translate(
            &mut state,
            StreamEvent::Error {
                message: "rate limit exceeded".into(),
                code: Some("rate_limit_exceeded".into()),
            },
        );

        // assert — code 가 message 안 포함.
        assert_eq!(1, events.len());
        match &events[0] {
            Err(LlmError::Transport { msg }) => {
                assert!(msg.contains("rate_limit_exceeded"));
                assert!(msg.contains("rate limit exceeded"));
            }
            other => panic!("expected Err(Transport), got: {other:?}"),
        }

        // act — code None
        let events_2 = translate(
            &mut state,
            StreamEvent::Error {
                message: "unknown".into(),
                code: None,
            },
        );
        match &events_2[0] {
            Err(LlmError::Transport { msg }) => {
                assert!(msg.contains("unknown"));
                assert!(!msg.contains('(')); // code 부재 → 괄호 부재.
            }
            other => panic!("expected Err(Transport), got: {other:?}"),
        }
    }
}
