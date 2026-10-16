//! 통합 테스트용 LLM stream script vocabulary — `tool_call_script` /
//! `no_tool_call_script` / `parallel_tool_call_script` / `error_chunk_script` /
//! `aborted_chunk_script` / `user_msg` 등.
//!
//! `MockLlm::scripted(tool_call_script())` 또는 `MultiTurnMockLlm::new(vec![...])`
//! 와 함께 사용.

use fug_types::{AgentMessage, Committed, LlmStopReason, MessageId, NoCustom, Partial, ToolCallId};

use crate::llm::{LlmError, LlmStreamEvent};

/// 1 turn 의 toolCall script — `echo` 도구를 `{"k":"v"}` 인자로 호출. `Done`
/// 의 stop_reason 은 `ToolUse`.
///
/// `EchoTool` 이 등록된 `ToolRegistry` 와 짝을 이뤄 happy turn 시뮬.
pub fn tool_call_script() -> Vec<Result<LlmStreamEvent, LlmError>> {
    vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_tc".into()),
        }),
        Ok(LlmStreamEvent::ToolCallChunk {
            id: ToolCallId("c_e".into()),
            name_delta: Some("echo".into()),
            args_delta: Some(r#"{"k":"v"}"#.into()),
        }),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::ToolUse,
            usage: None,
        }),
    ]
}

/// 1 turn 의 *no toolCall* script — text chunk 만 emit, `Done` 의 stop_reason
/// `EndTurn`. B4 `classify_assistant` 가 `Stop::NoToolCalls` (Soft) 발사.
pub fn no_tool_call_script() -> Vec<Result<LlmStreamEvent, LlmError>> {
    vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_text".into()),
        }),
        Ok(LlmStreamEvent::Chunk {
            delta: "ok".into(),
        }),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::EndTurn,
            usage: None,
        }),
    ]
}

/// 1 turn 의 *2 개 parallel toolCall* script — `echo({"k":"a"})` + `echo({"k":"b"})`
/// 의 두 ToolCallChunk 가 *서로 다른 `ToolCallId`* 로 emit → classify_assistant
/// 가 `state.current_tool_calls` 에 2 entry 박음. B5 tool_batch 의 *Sequential
/// / Parallel 분기* 통합 회귀의 LLM-side input.
///
/// `harness.config.tool_execution` 또는 `ConfigPatch.tool_execution` 으로 mode
/// 선택. EchoTool 등록 필요.
pub fn parallel_tool_call_script() -> Vec<Result<LlmStreamEvent, LlmError>> {
    vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_par".into()),
        }),
        Ok(LlmStreamEvent::ToolCallChunk {
            id: ToolCallId("c_a".into()),
            name_delta: Some("echo".into()),
            args_delta: Some(r#"{"k":"a"}"#.into()),
        }),
        Ok(LlmStreamEvent::ToolCallChunk {
            id: ToolCallId("c_b".into()),
            name_delta: Some("echo".into()),
            args_delta: Some(r#"{"k":"b"}"#.into()),
        }),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::ToolUse,
            usage: None,
        }),
    ]
}

/// 1 turn 의 *Transport 에러 chunk* script — `MessageStart → Err(LlmError::
/// Transport) → Done`. B3 의 stream consume 가 `Stop::StreamError { msg }`
/// (Hard) 발사. *MessageStart 가 첫 chunk* invariant 준수 (B3 의 protocol err
/// 회피).
pub fn error_chunk_script() -> Vec<Result<LlmStreamEvent, LlmError>> {
    vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_err".into()),
        }),
        Err(LlmError::Transport {
            msg: "synthetic transport error".into(),
        }),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::EndTurn,
            usage: None,
        }),
    ]
}

/// 1 turn 의 *Aborted chunk* script — `MessageStart → Err(LlmError::Aborted) →
/// Done`. B3 의 stream consume 가 `Stop::StreamAborted` (Hard) 발사. cancel
/// 토큰 발동과 무관 — LLM 측 abort 신호가 *데이터* 로 전달.
pub fn aborted_chunk_script() -> Vec<Result<LlmStreamEvent, LlmError>> {
    vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_abort".into()),
        }),
        Err(LlmError::Aborted),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::EndTurn,
            usage: None,
        }),
    ]
}

/// 통합 테스트용 user `Committed<AgentMessage<NoCustom>>` 헬퍼.
pub fn user_msg(text: &str) -> Committed<AgentMessage<NoCustom>> {
    Partial(AgentMessage::User(text.into())).commit()
}
