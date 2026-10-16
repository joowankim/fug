//! B4 Turn-Stage — 마지막 assistant 메시지에서 ToolCallBlock 추출. toolCall 0 → NoToolCalls.
//!
//! design ref: `docs/concept/04-stages.md § B4`.
//!
//! # Required practices
//!
//! - I7 (closed termination): toolCall 0 시 `Stop::NoToolCalls` (Soft) — A3 가
//!   follow-up 큐 확인 후 분기.
//! - cross-yield borrow 회피: state.transcript 의 마지막 메시지를 *진입 시 1 회
//!   `get().clone()` snapshot* 후 stream! 안 owned local 만 사용. state.current_tool_calls
//!   set 은 종료 직전 1 회 mut write (yield 없음).
//! - I4 ordering: (UnvalidatedCall, ToolCallId) tuple 보존 — LLM 이 emit 한 id 를
//!   B5 ToolStart/ToolEnd event 식별자로 통일 (디자인 결정 1).
//!
//! # 마지막 메시지 분류
//!
//! - `AgentMessage::Assistant(asst)` + ToolCallBlock ≥ 1 → tool_calls 추출 + 자연 종료.
//! - `AgentMessage::Assistant(asst)` + ToolCallBlock 0 → `Stop::NoToolCalls`.
//! - `AgentMessage::User(_) | ToolResult(_) | Custom(_)` → `Stop::NoToolCalls`
//!   (B3 가 transcript push 안 했거나 protocol 위반).
//! - 빈 transcript → `Stop::NoToolCalls`.

use async_stream::stream;
use fug_types::{AgentMessage, ContentBlock, CustomMsg, Stop, ToolCallId};
use futures::stream::BoxStream;

use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;
use crate::typestate::call::UnvalidatedCall;

/// `state.transcript` 의 마지막 메시지가 *assistant* 이면 `ContentBlock::ToolCall`
/// 들을 `(UnvalidatedCall, ToolCallId)` tuple Vec 으로 추출 + `state.current_tool_calls`
/// 에 set. 0 개 또는 마지막이 assistant 가 아니면 `Stop::NoToolCalls`.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::classify_assistant};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     classify_assistant(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn classify_assistant<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // 진입 시 마지막 assistant 의 ToolCallBlock *만* extract (text/thinking 등 미사용
    // content 는 clone 안 함 — read assistant once, allocate only the tuple Vec).
    let tool_calls: Vec<(UnvalidatedCall, ToolCallId)> = state
        .transcript
        .last()
        .and_then(|c| match c.get() {
            AgentMessage::Assistant(asst) => Some(&asst.content),
            _ => None,
        })
        .map(|content| {
            content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolCall(tc) => Some((
                        UnvalidatedCall {
                            tool_name: tc.name.clone(),
                            raw_args: tc.arguments.clone(),
                        },
                        tc.id.clone(),
                    )),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    Box::pin(stream! {
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        if tool_calls.is_empty() {
            yield StageItem::Stop(Stop::NoToolCalls);
            return;
        }
        // 종료 직전 1 회 mut write (yield 없음).
        state.current_tool_calls = tool_calls;
    })
}

#[cfg(test)]
mod tests {
    use fug_types::{
        AgentMessage, AssistantMessage, Committed, ContentBlock, MessageId, NoCustom, Partial,
        TextBlock, ToolCallBlock,
    };

    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    fn assistant_with_tool_calls(blocks: Vec<ContentBlock>) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::Assistant(AssistantMessage {
            id: MessageId("m_1".into()),
            content: blocks,
            stop_reason: None,
            usage: None,
        }))
        .commit()
    }

    #[tokio::test]
    async fn classify_assistant_with_tool_call_block_sets_current_tool_calls() {
        // ζ-5b: ToolCallBlock 1 → state.current_tool_calls 에 (call, id) tuple 1.
        // arrange — transcript 마지막 = assistant w/ ToolCall.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.transcript.push(assistant_with_tool_calls(vec![
            ContentBlock::ToolCall(ToolCallBlock {
                id: ToolCallId("c_a".into()),
                name: "echo".into(),
                arguments: r#"{"k":"v"}"#.into(),
            }),
        ]));
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            classify_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + current_tool_calls 1.
        assert!(matches!(result, Ok(())));
        assert_eq!(1, state.current_tool_calls.len());
        let (call, id) = &state.current_tool_calls[0];
        assert_eq!("echo", call.tool_name);
        assert_eq!(r#"{"k":"v"}"#, call.raw_args);
        assert_eq!("c_a", id.0);
    }

    #[tokio::test]
    async fn classify_assistant_with_assistant_no_tool_call_yields_no_tool_calls() {
        // ζ-5b: assistant 의 content 가 *Text 만* — toolCall 0 → Stop::NoToolCalls (Soft).
        // arrange — transcript 마지막 = assistant w/ Text only.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.transcript.push(assistant_with_tool_calls(vec![
            ContentBlock::Text(TextBlock { text: "hi".into() }),
        ]));
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            classify_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::NoToolCalls) + current_tool_calls 미set.
        assert!(matches!(result, Err(Stop::NoToolCalls)));
        assert!(state.current_tool_calls.is_empty());
    }

    #[tokio::test]
    async fn classify_assistant_with_last_user_message_yields_no_tool_calls() {
        // ζ-5b: 마지막 = User → assistant 가 아님 → Stop::NoToolCalls (defensive —
        // B3 가 transcript push 안 한 protocol 위반 시점에도 안전 종료).
        // arrange — transcript 마지막 = User.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            classify_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::NoToolCalls).
        assert!(matches!(result, Err(Stop::NoToolCalls)));
        assert!(state.current_tool_calls.is_empty());
    }

    #[tokio::test]
    async fn classify_assistant_cancel_pre_yields_external_abort() {
        // ζ-5b: 진입 전 cancel → Stop::ExternalAbort. current_tool_calls 미set.
        // arrange — assistant w/ toolCall + cancel pre-set.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.transcript.push(assistant_with_tool_calls(vec![
            ContentBlock::ToolCall(ToolCallBlock {
                id: ToolCallId("c_a".into()),
                name: "echo".into(),
                arguments: "{}".into(),
            }),
        ]));
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            classify_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + current_tool_calls 미set.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.current_tool_calls.is_empty());
    }
}
