//! B3 Turn-Stage — LLM stream 소비 → Partial 누적 → Committed assistant.
//!
//! design ref: `docs/concept/04-stages.md § B3`.
//!
//! 본문 generator 는 *제어 흐름 골격* 만 — yield/return 분배 외 로직 0. 각 LLM
//! event 의 *분기 의미* 는 `StreamAssistantState::on_*` handler 가 책임 (pure
//! sync, 단위 테스트 단순).
//!
//! # Performance caveat (ζ-5b 검토)
//!
//! 매 chunk 마다 `AssistantUpdate` event 가 `Partial<AssistantMessage>::clone()`
//! 후 `Arc::new(...)` 로 read-only snapshot 을 emit — N 개 chunk 시 *누적 content
//! 가 매번 clone* 되어 O(N²) bytes 복사. 일반 LLM stream (50~200 chunk) 에선
//! 절대 비용 미미하지만, 1000+ chunk 장기 stream 에선 부담. 정합 fix 는 ζ-5b 의
//! `MessageRef` API 결정 (delta-only emit / `Arc<Vec<ContentBlock>>` CoW 등) —
//! 본 prototype 은 *명시적 shape* 우선.

use std::sync::Arc;

use async_stream::stream;
use fug_types::{
    AgentEvent, AgentMessage, AssistantMessage, Committed, ContentBlock, CustomMsg, LlmStopReason,
    MessageId, MessageRef, Partial, ProviderId, ReasoningContextBlock, ReasoningTraceBlock, Stop,
    TextBlock, ToolCallBlock, ToolCallId, Usage,
};
use futures::stream::{BoxStream, StreamExt};

use crate::llm::{LlmError, LlmStreamEvent};
use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

// Protocol violation messages — kernel-internal contract 위반 사유를 *상수* 로
// 묶어 raw string 중복 + 테스트의 fragile `contains(..)` 매칭을 차단한다. 모두
// `Stop::StreamError { msg }` payload 로 전달.
//
// `Stop::StreamError` variant 는 provider transport msg 도 함께 받는다 (ζ-2
// 결정). 향후 kernel-internal protocol violation 을 별 variant 로 분리하면
// (ζ-2 follow-up) 본 상수들은 자연 제거.
const PROTOCOL_ERR_CHUNK_BEFORE_START: &str = "Chunk before MessageStart";
const PROTOCOL_ERR_TOOL_CHUNK_BEFORE_START: &str = "ToolCallChunk before MessageStart";
const PROTOCOL_ERR_REASONING_TRACE_CHUNK_BEFORE_START: &str = "ReasoningTraceChunk before MessageStart";
const PROTOCOL_ERR_REASONING_CONTEXT_CHUNK_BEFORE_START: &str = "ReasoningContextChunk before MessageStart";
const PROTOCOL_ERR_DONE_BEFORE_START: &str = "Done before MessageStart";
const PROTOCOL_ERR_NO_PENDING_REQUEST: &str =
    "stream_assistant invoked without pending LlmRequest";
const PROTOCOL_ERR_STREAM_ENDED_WITHOUT_DONE: &str = "LLM stream ended without Done event";

/// B3 Turn-Stage — LLM stream 을 소비해 Partial 을 누적하고 최종 Committed
/// assistant 를 yield.
///
/// design ref: `docs/concept/04-stages.md § B3`.
///
/// 본문은 *handler 합성* 골격: cancel pre-check → `state.pending_llm_request`
/// take → `ctx.llm.stream()` 진입 → loop (cancel polling + handler 호출 +
/// `StepOutcome` 분배) → stream 자연 종료 처리.
///
/// # Required practices
///
/// - LLM provider 첫 이벤트는 `LlmStreamEvent::MessageStart { id }` 로 가정.
///   다른 첫 이벤트가 도착하면 handler 가 `Stop::StreamError` 데이터화.
/// - `state.pending_llm_request` 는 B2 prepare_llm_context 가 set. 본 stage 는
///   `Option::take()` 로 *소비*. 없으면 `Stop::StreamError` (ζ-4 prototype 시점엔
///   호출자 (테스트) 가 직접 set).
/// - event loop 마다 cancel 체크 — `if ctx.cancel.is_cancelled() { ... }`.
/// - LLM stream 의 `Err(LlmError::Transport { msg })` → `Stop::StreamError { msg }`.
///   `Err(LlmError::Aborted)` → `Stop::StreamAborted`.
///
/// # 예시 (시그니처 + 호출 모양 — drive_stage 와 결합)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::stream_assistant};
/// # use fug_kernel::{KernelConfig, MockLlm, RunState, StageCtx, ToolRegistry};
/// # use fug_types::{LlmRequest, NoCustom};
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// state.pending_llm_request = Some(LlmRequest::new("mock-model"));
/// let _result = drive_stage(
///     stream_assistant(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn stream_assistant<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // *cross-yield borrow 회피*: state 의 mut field 는 stream 진입 *전* 에 take.
    let req = state.pending_llm_request.take();
    Box::pin(stream! {
        let Some(req) = req else {
            yield StageItem::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_NO_PENDING_REQUEST.into(),
            });
            return;
        };
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        let mut llm_stream = ctx.llm.stream(req, ctx.cancel).await;
        let mut sas = StreamAssistantState::default();

        while let Some(ev) = llm_stream.next().await {
            if ctx.cancel.is_cancelled() {
                yield StageItem::Stop(Stop::ExternalAbort);
                return;
            }
            let outcome: StepOutcome<C> = match ev {
                Ok(LlmStreamEvent::MessageStart { id }) => sas.on_message_start(id),
                Ok(LlmStreamEvent::Chunk { delta }) => sas.on_text_chunk(&delta),
                Ok(LlmStreamEvent::ToolCallChunk { id, name_delta, args_delta }) =>
                    sas.on_tool_chunk(id, name_delta, args_delta),
                Ok(LlmStreamEvent::ReasoningTraceChunk { delta, signature_delta }) =>
                    sas.on_reasoning_trace_chunk(&delta, signature_delta.as_deref()),
                Ok(LlmStreamEvent::ReasoningContextChunk { provider_tag, opaque_payload }) =>
                    sas.on_reasoning_context_chunk(provider_tag, opaque_payload),
                Ok(LlmStreamEvent::Done { stop_reason, usage }) => {
                    // FUG-66 — LLM이 응답한 turn의 usage를 kernel actor의 공유 state에 record.
                    // Anthropic input_tokens는 매 turn 누적 context 크기 자체이므로 *덮어쓰기*.
                    if let Some(u) = usage {
                        ctx.usage.write().await.record(u);
                    }
                    sas.on_done(stop_reason, usage)
                }
                Err(LlmError::Transport { msg }) => StepOutcome::Stop(Stop::StreamError { msg }),
                Err(LlmError::Aborted) => StepOutcome::Stop(Stop::StreamAborted),
            };
            match outcome {
                StepOutcome::Event(e) => yield StageItem::Event(e),
                StepOutcome::Commit(c) => {
                    // ζ-5b 보완 (디자인 결정 11): B3 의 transcript push 책임.
                    // B4 가 transcript.last() 로 마지막 assistant 를 읽으므로 본
                    // stage 가 *Commit yield 와 동시에* transcript 에 진입시킨다.
                    // (Required practices 7 — transcript mutation 은 B1/B3/B6.)
                    state.transcript.push(c.clone());
                    yield StageItem::Commit(c);
                    return;
                }
                StepOutcome::Stop(s) => {
                    yield StageItem::Stop(s);
                    return;
                }
            }
        }
        // stream 이 Done 없이 끝남 (provider 버그) — StreamError.
        yield StageItem::Stop(Stop::StreamError {
            msg: PROTOCOL_ERR_STREAM_ENDED_WITHOUT_DONE.into(),
        });
    })
}

/// Handler 가 반환하는 *분기 의미* — generator 본문이 yield/return 분배.
///
/// `Event` 는 *yield 후 continue*, `Commit` 은 *yield 후 자연 종료*, `Stop` 은
/// *yield 후 short-circuit*. `MessageRef<C>` 를 직접 enum payload 로 두지 않고
/// `AgentEvent::*` variant 째 박는 이유는 handler 가 `MessageStart` vs
/// `AssistantUpdate` event variant 선택을 *책임* 지게 하기 위함.
#[derive(Debug)]
enum StepOutcome<C: CustomMsg> {
    Event(AgentEvent<C>),
    Commit(Committed<AgentMessage<C>>),
    Stop(Stop),
}

/// stream_assistant 의 *누적 상태* — generator 의 borrow 와 분리된 owned 상태.
///
/// `partial` 은 `LlmStreamEvent::MessageStart` 수신 후 `Some` 으로 진입,
/// `Done` 에 `take()` 로 소비. 다른 variant 가 `None` 상태에서 도착하면
/// *방어적 Stop*.
#[derive(Default)]
struct StreamAssistantState {
    partial: Option<Partial<AssistantMessage>>,
}

impl StreamAssistantState {
    /// 첫 이벤트 — provider id 로 빈 placeholder 시드 + `AgentEvent::MessageStart` yield.
    fn on_message_start<C: CustomMsg>(&mut self, id: MessageId) -> StepOutcome<C> {
        let p = Partial(AssistantMessage {
            id,
            content: Vec::new(),
            stop_reason: None,
            usage: None,
        });
        let view = MessageRef::Partial(Arc::new(p.clone()));
        self.partial = Some(p);
        StepOutcome::Event(AgentEvent::MessageStart { message: view })
    }

    /// `LlmStreamEvent::Chunk { delta }` 처리 — 마지막 TextBlock 에 누적 또는
    /// 새 TextBlock push. `partial` 가 `None` 이면 protocol 위반 → Stop.
    fn on_text_chunk<C: CustomMsg>(&mut self, delta: &str) -> StepOutcome<C> {
        let Some(p) = self.partial.as_mut() else {
            return StepOutcome::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_CHUNK_BEFORE_START.into(),
            });
        };
        accumulate_text(&mut p.0, delta);
        let view = MessageRef::Partial(Arc::new(p.clone()));
        StepOutcome::Event(AgentEvent::AssistantUpdate { message: view })
    }

    /// `LlmStreamEvent::ToolCallChunk` 처리 — 같은 ToolCallId 의 chunk 가 *같은*
    /// ToolCallBlock 에 누적, 다른 id 는 새 block push.
    fn on_tool_chunk<C: CustomMsg>(
        &mut self,
        id: ToolCallId,
        name_delta: Option<String>,
        args_delta: Option<String>,
    ) -> StepOutcome<C> {
        let Some(p) = self.partial.as_mut() else {
            return StepOutcome::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_TOOL_CHUNK_BEFORE_START.into(),
            });
        };
        accumulate_tool_call(&mut p.0, &id, name_delta.as_deref(), args_delta.as_deref());
        let view = MessageRef::Partial(Arc::new(p.clone()));
        StepOutcome::Event(AgentEvent::AssistantUpdate { message: view })
    }

    /// `LlmStreamEvent::ReasoningTraceChunk` 처리 — 마지막 ReasoningTraceBlock 에 text +
    /// signature 누적, 마지막이 다른 종류 block 이면 새 ReasoningTraceBlock push.
    /// `partial` 가 `None` 이면 protocol 위반 → Stop.
    fn on_reasoning_trace_chunk<C: CustomMsg>(
        &mut self,
        delta: &str,
        signature_delta: Option<&str>,
    ) -> StepOutcome<C> {
        let Some(p) = self.partial.as_mut() else {
            return StepOutcome::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_REASONING_TRACE_CHUNK_BEFORE_START.into(),
            });
        };
        accumulate_reasoning_trace(&mut p.0, delta, signature_delta);
        let view = MessageRef::Partial(Arc::new(p.clone()));
        StepOutcome::Event(AgentEvent::AssistantUpdate { message: view })
    }

    /// `LlmStreamEvent::ReasoningContextChunk` 처리 — *whole-arrival* 패턴이라
    /// 별도 ContentBlock 으로 push (직전 Text/ToolCall block 의 암묵 종료
    /// 신호). 같은 block 에 누적하지 않음 (ReasoningTraceChunk 와의 차이).
    /// `partial` 가 `None` 이면 protocol 위반 → Stop.
    fn on_reasoning_context_chunk<C: CustomMsg>(
        &mut self,
        provider_tag: ProviderId,
        opaque_payload: String,
    ) -> StepOutcome<C> {
        let Some(p) = self.partial.as_mut() else {
            return StepOutcome::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_REASONING_CONTEXT_CHUNK_BEFORE_START.into(),
            });
        };
        p.0.content.push(ContentBlock::ReasoningContext(ReasoningContextBlock {
            provider_tag,
            opaque_payload,
        }));
        let view = MessageRef::Partial(Arc::new(p.clone()));
        StepOutcome::Event(AgentEvent::AssistantUpdate { message: view })
    }

    /// 종료 이벤트 — 누적 partial 에 stop_reason/usage stamp 후 Committed 변환.
    fn on_done<C: CustomMsg>(
        &mut self,
        stop_reason: LlmStopReason,
        usage: Option<Usage>,
    ) -> StepOutcome<C> {
        let Some(mut p) = self.partial.take() else {
            return StepOutcome::Stop(Stop::StreamError {
                msg: PROTOCOL_ERR_DONE_BEFORE_START.into(),
            });
        };
        p.0.stop_reason = Some(stop_reason);
        p.0.usage = usage;
        let committed = Partial(AgentMessage::Assistant(p.0)).commit();
        StepOutcome::Commit(committed)
    }
}

/// 마지막 block 이 TextBlock 이면 그 텍스트 끝에 delta 추가, 아니면 새 TextBlock push.
fn accumulate_text(msg: &mut AssistantMessage, delta: &str) {
    if let Some(ContentBlock::Text(last)) = msg.content.last_mut() {
        last.text.push_str(delta);
    } else {
        msg.content.push(ContentBlock::Text(TextBlock {
            text: delta.to_string(),
        }));
    }
}

/// 마지막 block 이 ReasoningTraceBlock 이면 text/signature 를 거기에 누적, 아니면 새
/// ReasoningTraceBlock push. signature_delta 가 `Some` 일 때 기존 signature 가 `None`
/// 이면 빈 string 으로 초기화 후 누적 — partial signature 의 streaming 지원.
fn accumulate_reasoning_trace(msg: &mut AssistantMessage, delta: &str, sig_delta: Option<&str>) {
    if let Some(ContentBlock::ReasoningTrace(last)) = msg.content.last_mut() {
        last.text.push_str(delta);
        if let Some(sd) = sig_delta {
            last.signature.get_or_insert_with(String::new).push_str(sd);
        }
    } else {
        msg.content.push(ContentBlock::ReasoningTrace(ReasoningTraceBlock {
            text: delta.to_string(),
            signature: sig_delta.map(str::to_string),
        }));
    }
}

/// 같은 ToolCallId 의 ToolCallBlock 이 마지막에 있으면 누적, 아니면 새 block push.
fn accumulate_tool_call(
    msg: &mut AssistantMessage,
    id: &ToolCallId,
    name_delta: Option<&str>,
    args_delta: Option<&str>,
) {
    let needs_new = !matches!(
        msg.content.last(),
        Some(ContentBlock::ToolCall(block)) if &block.id == id
    );
    if needs_new {
        msg.content.push(ContentBlock::ToolCall(ToolCallBlock {
            id: id.clone(),
            name: String::new(),
            arguments: String::new(),
        }));
    }
    let Some(ContentBlock::ToolCall(block)) = msg.content.last_mut() else {
        // 직전 push 보장으로 unreachable, 방어적 fallback.
        return;
    };
    if let Some(nd) = name_delta {
        block.name.push_str(nd);
    }
    if let Some(ad) = args_delta {
        block.arguments.push_str(ad);
    }
}

#[cfg(test)]
mod tests {
    use fug_types::{
        AgentEvent, ContentBlock, LlmRequest, LlmStopReason, MessageId, NoCustom, ToolCallId,
    };

    use crate::llm::LlmStreamEvent;
    use crate::stage::drive_stage;
    use crate::state::RunState;
    use crate::testing::MockLlm;

    use super::*;

    #[test]
    fn on_message_start_emits_message_start_event_and_seeds_partial() {
        // arrange
        let mut sas = StreamAssistantState::default();
        let id = MessageId("m_seed".into());

        // act
        let outcome: StepOutcome<NoCustom> = sas.on_message_start(id.clone());

        // assert — Event(MessageStart) yield + partial 가 동일 id 로 시드.
        match outcome {
            StepOutcome::Event(AgentEvent::MessageStart { message }) => match message {
                MessageRef::Partial(arc) => assert_eq!(id, arc.0.id),
                _ => panic!("expected Partial view"),
            },
            other => panic!("expected MessageStart event, got {other:?}"),
        }
        assert!(sas.partial.is_some());
    }

    #[test]
    fn on_text_chunk_appends_to_last_text_block_when_continuous() {
        // arrange — partial 시드 후 첫 텍스트 chunk → 두 번째 chunk.
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_text".into()));
        let _ = sas.on_text_chunk::<NoCustom>("hel");

        // act
        let _ = sas.on_text_chunk::<NoCustom>("lo");

        // assert — 두 chunk 가 *같은* TextBlock 에 누적.
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::Text(t) => assert_eq!("hello", t.text),
            _ => panic!("expected TextBlock"),
        }
    }

    #[test]
    fn on_text_chunk_pushes_new_text_block_after_other_block() {
        // arrange — text → tool_call → text 시퀀스 → 두 번째 text 는 *새* block.
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_mix".into()));
        let _ = sas.on_text_chunk::<NoCustom>("a");
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_1".into()),
            Some("search".into()),
            Some("{}".into()),
        );

        // act
        let _ = sas.on_text_chunk::<NoCustom>("b");

        // assert — content vec 길이 3, [Text("a"), ToolCall, Text("b")].
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(3, partial.0.content.len());
        assert!(matches!(&partial.0.content[0], ContentBlock::Text(t) if t.text == "a"));
        assert!(matches!(&partial.0.content[1], ContentBlock::ToolCall(_)));
        assert!(matches!(&partial.0.content[2], ContentBlock::Text(t) if t.text == "b"));
    }

    #[test]
    fn on_tool_chunk_appends_to_matching_id_block() {
        // arrange — 같은 ToolCallId 의 두 chunk 가 같은 block 에 누적.
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_tool".into()));
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_42".into()),
            Some("se".into()),
            Some(r#"{"q":"#.into()),
        );

        // act
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_42".into()),
            Some("arch".into()),
            Some(r#""rust"}"#.into()),
        );

        // assert — block 1 개, name + arguments 누적.
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::ToolCall(block) => {
                assert_eq!("c_42", block.id.0);
                assert_eq!("search", block.name);
                assert_eq!(r#"{"q":"rust"}"#, block.arguments);
            }
            _ => panic!("expected ToolCallBlock"),
        }
    }

    #[test]
    fn on_tool_chunk_pushes_new_block_for_different_id() {
        // arrange
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_two".into()));
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_1".into()),
            Some("a".into()),
            None,
        );

        // act
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_2".into()),
            Some("b".into()),
            None,
        );

        // assert — 다른 id 는 새 block.
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(2, partial.0.content.len());
    }

    #[test]
    fn on_tool_chunk_with_only_args_delta_appends_without_name_delta() {
        // `accumulate_tool_call` 의 `if let Some(nd) = name_delta` None arm 커버 —
        // provider 가 tool name 은 첫 chunk 에서만 보내고 후속 chunk 는 args delta 만
        // 보내는 자연스러운 streaming 패턴.

        // arrange — name 시드 후, 두 번째 chunk 는 args 만.
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_name_first".into()));
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_seed".into()),
            Some("fn".into()),
            Some("{}".into()),
        );

        // act — name_delta = None, args_delta 만 누적.
        let _ = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_seed".into()),
            None,
            Some(r#"{"k":"v"}"#.into()),
        );

        // assert — name 유지 ("fn"), arguments 만 누적.
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::ToolCall(block) => {
                assert_eq!("c_seed", block.id.0);
                assert_eq!("fn", block.name);
                assert_eq!(r#"{}{"k":"v"}"#, block.arguments);
            }
            _ => panic!("expected ToolCallBlock"),
        }
    }

    #[test]
    fn on_reasoning_trace_chunk_appends_to_last_thinking_block_when_continuous() {
        // Anthropic 의 thinking_delta 가 연속해서 도착하면 같은 ReasoningTraceBlock
        // 의 text 에 누적. signature 도 같은 block 에 묶임 (provider 가 signature
        // 를 마지막에 1회 보냄).

        // arrange — partial 시드 후 첫 thinking chunk (text only).
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_think".into()));
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("step1 ", None);

        // act — 두 번째 chunk 가 text + signature.
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("step2", Some("sig"));

        // assert — block 1 개, text 누적 "step1 step2", signature "sig".
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::ReasoningTrace(t) => {
                assert_eq!("step1 step2", t.text);
                assert_eq!(Some("sig".to_string()), t.signature);
            }
            _ => panic!("expected ReasoningTraceBlock"),
        }
    }

    #[test]
    fn on_reasoning_trace_chunk_consecutive_text_only_chunks_accumulate_without_signature() {
        // Anthropic streaming 의 가장 흔한 패턴 — thinking_delta event 가 *text 만*
        // (signature 없이) 여러 chunk 로 도착. 같은 ReasoningTraceBlock 에 text 누적되며
        // signature 는 `None` 유지 (provider 가 *마지막에* signature_delta 1회).

        // arrange — partial 시드 후 첫 thinking chunk (text only, sig=None).
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_think_continued".into()));
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("step1 ", None);

        // act — 두 번째 chunk 도 signature_delta=None — text 만 누적.
        // accumulate_reasoning_trace 의 *기존 ReasoningTraceBlock 있음 + sig_delta=None* 분기.
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("step2", None);

        // assert — block 1 개, text "step1 step2", signature 그대로 None.
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::ReasoningTrace(t) => {
                assert_eq!("step1 step2", t.text);
                assert!(t.signature.is_none());
            }
            _ => panic!("expected ReasoningTraceBlock"),
        }
    }

    #[test]
    fn on_reasoning_trace_chunk_pushes_new_block_after_text_block() {
        // thinking → text → thinking 시퀀스의 두 번째 thinking 은 *새*
        // ReasoningTraceBlock. (현 Anthropic 응답은 thinking → text 일방향이지만,
        // interleaving 가능성을 type 차원에서 보존.)

        // arrange
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_mix_t".into()));
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("ponder", None);
        let _ = sas.on_text_chunk::<NoCustom>("answer");

        // act
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("again", None);

        // assert — content vec 길이 3: [Thinking, Text, Thinking].
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(3, partial.0.content.len());
        assert!(matches!(&partial.0.content[0], ContentBlock::ReasoningTrace(t) if t.text == "ponder"));
        assert!(matches!(&partial.0.content[1], ContentBlock::Text(t) if t.text == "answer"));
        assert!(matches!(&partial.0.content[2], ContentBlock::ReasoningTrace(t) if t.text == "again"));
    }

    #[test]
    fn on_reasoning_trace_chunk_signature_only_appends_to_existing_thinking_block() {
        // Anthropic 의 signature_delta event 는 text delta 없이 signature 만
        // 보내는 형태 (delta="", signature_delta=Some). 기존 ReasoningTraceBlock 의
        // signature 필드만 누적되어야 한다.

        // arrange — thinking text 시드 (signature None).
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_sig".into()));
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("body", None);

        // act — delta 빈 string, signature_delta 만.
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("", Some("S0"));
        let _ = sas.on_reasoning_trace_chunk::<NoCustom>("", Some("S1"));

        // assert — block 1 개, text "body" 유지, signature "S0S1".
        let partial = sas.partial.as_ref().expect("partial seeded");
        assert_eq!(1, partial.0.content.len());
        match &partial.0.content[0] {
            ContentBlock::ReasoningTrace(t) => {
                assert_eq!("body", t.text);
                assert_eq!(Some("S0S1".to_string()), t.signature);
            }
            _ => panic!("expected ReasoningTraceBlock"),
        }
    }

    #[test]
    fn on_done_stamps_stop_reason_usage_and_commits() {
        // arrange — partial 시드 + 누적 텍스트 + Done.
        let mut sas = StreamAssistantState::default();
        let _ = sas.on_message_start::<NoCustom>(MessageId("m_done".into()));
        let _ = sas.on_text_chunk::<NoCustom>("done");
        let usage = Usage {
            input_tokens: 10,
            output_tokens: 20,
        };

        // act
        let outcome = sas.on_done::<NoCustom>(LlmStopReason::EndTurn, Some(usage));

        // assert — Commit(Assistant), partial take, stop_reason/usage stamp.
        match outcome {
            StepOutcome::Commit(committed) => match committed.get() {
                AgentMessage::Assistant(asst) => {
                    assert_eq!(Some(LlmStopReason::EndTurn), asst.stop_reason);
                    assert_eq!(Some(usage), asst.usage);
                    assert_eq!(1, asst.content.len());
                }
                _ => panic!("expected Assistant variant"),
            },
            other => panic!("expected Commit, got {other:?}"),
        }
        assert!(sas.partial.is_none());
    }

    #[test]
    fn on_text_chunk_without_message_start_returns_stream_error_stop() {
        // arrange — partial 시드 *없이* text chunk.
        let mut sas = StreamAssistantState::default();

        // act
        let outcome = sas.on_text_chunk::<NoCustom>("hi");

        // assert — Stop::StreamError 데이터화 (protocol 위반 방어).
        match outcome {
            StepOutcome::Stop(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_CHUNK_BEFORE_START, msg);
            }
            other => panic!("expected Stop(StreamError), got {other:?}"),
        }
    }

    #[test]
    fn on_tool_chunk_without_message_start_returns_stream_error_stop() {
        // arrange — partial 시드 없이 tool chunk → protocol 위반.
        let mut sas = StreamAssistantState::default();

        // act
        let outcome = sas.on_tool_chunk::<NoCustom>(
            ToolCallId("c_orphan".into()),
            Some("search".into()),
            None,
        );

        // assert — Stop::StreamError 데이터화.
        match outcome {
            StepOutcome::Stop(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_TOOL_CHUNK_BEFORE_START, msg);
            }
            other => panic!("expected Stop(StreamError), got {other:?}"),
        }
    }

    #[test]
    fn on_reasoning_trace_chunk_without_message_start_returns_stream_error_stop() {
        // partial 시드 없이 thinking chunk → protocol 위반 데이터화.

        // arrange — partial 시드 없이.
        let mut sas = StreamAssistantState::default();

        // act
        let outcome = sas.on_reasoning_trace_chunk::<NoCustom>("orphan", None);

        // assert — Stop::StreamError 데이터화.
        match outcome {
            StepOutcome::Stop(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_REASONING_TRACE_CHUNK_BEFORE_START, msg);
            }
            other => panic!("expected Stop(StreamError), got {other:?}"),
        }
    }

    #[test]
    fn on_done_without_message_start_returns_stream_error_stop() {
        // arrange — partial 시드 없이 Done → protocol 위반 (LLM 이 message_start 생략).
        let mut sas = StreamAssistantState::default();

        // act
        let outcome = sas.on_done::<NoCustom>(LlmStopReason::EndTurn, None);

        // assert — Stop::StreamError 데이터화.
        match outcome {
            StepOutcome::Stop(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_DONE_BEFORE_START, msg);
            }
            other => panic!("expected Stop(StreamError), got {other:?}"),
        }
    }

    // ── stream_assistant 합성 단위 테스트 ──────────────────────────────
    // 04-stages.md B3 의 yield 시퀀스를 4 시나리오로 회귀. handler 단독 테스트가
    // 분기 의미를 *내부* 에서 검증한다면, 본 합성 테스트는 generator 골격 (handler
    // 호출 + cancel 체크 + StepOutcome 분배 + 자연/단락 종료) 을 *외부* 에서
    // exercise — drive_stage 와의 결합도 함께 회귀.

    use crate::testing::StageHarness;

    fn seed_request(state: &mut RunState<NoCustom>) {
        state.pending_llm_request = Some(LlmRequest::new("mock-model"));
    }

    #[tokio::test]
    async fn stream_assistant_normal_streaming() {
        // arrange — MessageStart → 2 Chunk → Done. drive_stage 가 모든 yield 라우팅.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_normal".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "hel".into(),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "lo".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let (harness, mut events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) 자연 종료. 1 MessageStart + 2 AssistantUpdate + 1 Commit.
        assert!(matches!(result, Ok(())));

        let mut events = Vec::new();
        while let Ok(ev) = events_rx.try_recv() {
            events.push(ev);
        }
        assert_eq!(3, events.len());
        assert!(matches!(events[0], AgentEvent::MessageStart { .. }));
        assert!(matches!(events[1], AgentEvent::AssistantUpdate { .. }));
        assert!(matches!(events[2], AgentEvent::AssistantUpdate { .. }));

        let committed = commits_rx.try_recv().expect("commit must arrive");
        match committed.get() {
            AgentMessage::Assistant(asst) => {
                assert_eq!("m_normal", asst.id.0);
                assert_eq!(Some(LlmStopReason::EndTurn), asst.stop_reason);
                // 누적 텍스트: "hel" + "lo" → 단일 TextBlock "hello".
                assert_eq!(1, asst.content.len());
                match &asst.content[0] {
                    ContentBlock::Text(t) => assert_eq!("hello", t.text),
                    _ => panic!("expected TextBlock"),
                }
            }
            _ => panic!("expected Assistant"),
        }
        // 후속 commit 없음 (B3 자연 종료).
        assert!(commits_rx.try_recv().is_err());

        // pending_llm_request 가 take 되어 None.
        assert!(state.pending_llm_request.is_none());

        // ζ-5b 보완 (디자인 결정 11): Commit 직전 transcript push — B4 가 읽을 자리.
        assert_eq!(1, state.transcript.len());
        match state.transcript[0].get() {
            AgentMessage::Assistant(asst) => assert_eq!("m_normal", asst.id.0),
            _ => panic!("expected Assistant in transcript"),
        }
    }

    #[tokio::test]
    async fn stream_assistant_commit_pushes_committed_assistant_into_transcript() {
        // ζ-5b 보완 (디자인 결정 11) — B3 의 transcript push 책임 회귀.
        // B4 classify_assistant 가 transcript.last() 로 마지막 assistant 를 읽어
        // ToolCallBlock 추출. B3 가 transcript 에 push 안 하면 B4 가 *마지막 = user*
        // 로 보고 NoToolCalls 오판. transcript push 가 happy turn 의 필수 조건.

        // arrange — MessageStart → Chunk → Done 시퀀스.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_push".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "hi".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) 자연 종료 + transcript.len() == 1 + 마지막 = Assistant.
        assert!(matches!(result, Ok(())));
        assert_eq!(1, state.transcript.len());
        match state.transcript.last().expect("transcript has assistant").get() {
            AgentMessage::Assistant(asst) => assert_eq!("m_push", asst.id.0),
            other => panic!("expected Assistant, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stream_assistant_transport_error_yields_stream_error_stop() {
        // arrange — MessageStart + Chunk 도착 후 Transport error.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_err".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "partial".into(),
            }),
            Err(LlmError::Transport {
                msg: "connection reset".into(),
            }),
        ]);
        let (harness, _events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::StreamError { msg }) short-circuit. commit 없음.
        match result {
            Err(Stop::StreamError { msg }) => assert!(msg.contains("connection reset")),
            other => panic!("expected Err(Stop::StreamError), got {other:?}"),
        }
        assert!(commits_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stream_assistant_external_cancel_before_stream_yields_external_abort() {
        // arrange — cancel 발동 후 stage 진입 → pre-check 가 즉시 catch.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_abort".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let (harness, mut events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort), event 0, commit 0.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(events_rx.try_recv().is_err());
        assert!(commits_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stream_assistant_llm_aborted_yields_stream_aborted() {
        // arrange — provider 가 LlmError::Aborted 발사 (HTTP 측 abort).
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_llmabort".into()),
            }),
            Err(LlmError::Aborted),
        ]);
        let (harness, _events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Stop::StreamAborted 데이터화. cancel 미발동이라 ExternalAbort 아님.
        assert!(matches!(result, Err(Stop::StreamAborted)));
        assert!(commits_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stream_assistant_without_pending_request_yields_stream_error() {
        // arrange — pending_llm_request 미set (B2 가 set 안 한 protocol 위반).
        let llm = MockLlm::scripted(vec![]);
        let (harness, _events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        // *seed_request 호출 안 함* — pending_llm_request 가 None.
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Stop::StreamError 데이터화 (LLM 호출 진입 전 단락).
        match result {
            Err(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_NO_PENDING_REQUEST, msg);
            }
            other => panic!("expected Err(Stop::StreamError), got {other:?}"),
        }
        assert!(commits_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stream_assistant_stream_ended_without_done_yields_stream_error() {
        // arrange — provider 가 MessageStart + Chunk 후 stream 을 *Done 없이* 종료.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_dropped".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "incomplete".into(),
            }),
        ]);
        let (harness, _events_rx, mut commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Stop::StreamError 데이터화 (provider 버그 방어). commit 없음.
        match result {
            Err(Stop::StreamError { msg }) => {
                assert_eq!(PROTOCOL_ERR_STREAM_ENDED_WITHOUT_DONE, msg);
            }
            other => panic!("expected Err(Stop::StreamError), got {other:?}"),
        }
        assert!(commits_rx.try_recv().is_err());
    }

    /// FUG-66 — `LlmStreamEvent::Done`의 `usage`가 actor의 `TokenUsageState`에
    /// record되는지 검증. 두 turn을 연속 실행해 *덮어쓰기* 동작도 한 case에서 확인한다
    /// (Anthropic input_tokens는 매 turn 누적 context 크기 자체라 덮어쓰기가 올바름).
    #[tokio::test]
    async fn stream_assistant_records_usage_to_actor_state_overwriting_previous_turn() {
        // arrange — 2 turn script. MultiTurnMockLlm은 stream() 호출마다 다음 script emit.
        let turn1 = vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_t1".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: Some(Usage {
                    input_tokens: 100,
                    output_tokens: 42,
                }),
            }),
        ];
        let turn2 = vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_t2".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: Some(Usage {
                    input_tokens: 250,
                    output_tokens: 80,
                }),
            }),
        ];
        let llm = crate::testing::MultiTurnMockLlm::new(vec![turn1, turn2]);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_llm(llm);

        // act — turn 1.
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();
        drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await
        .expect("turn 1 ok");

        // assert — turn 1 후 last_* = (100, 42).
        {
            let snapshot = harness.usage.read().await;
            assert_eq!(Some(100), snapshot.last_input_tokens);
            assert_eq!(Some(42), snapshot.last_output_tokens);
        }

        // act — turn 2 (같은 ctx, 같은 usage Arc 공유).
        seed_request(&mut state);
        drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await
        .expect("turn 2 ok");

        // assert — turn 2의 (250, 80)으로 덮어써짐.
        let snapshot = harness.usage.read().await;
        assert_eq!(Some(250), snapshot.last_input_tokens);
        assert_eq!(Some(80), snapshot.last_output_tokens);
    }

    /// FUG-66 — `Done.usage`가 `None`이면 actor state는 갱신되지 않는다 (이전 turn 값 보존,
    /// 초기 상태였다면 그대로 `None` 유지).
    #[tokio::test]
    async fn stream_assistant_skips_record_when_usage_is_none() {
        // arrange — Done에 usage가 None.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_no_usage".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_llm(llm);
        let mut state: RunState<NoCustom> = RunState::new();
        seed_request(&mut state);
        let ctx = harness.ctx();

        // act
        drive_stage(
            stream_assistant(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await
        .expect("ok");

        // assert — usage가 None이라 record 호출 0. 초기 상태 그대로.
        let snapshot = harness.usage.read().await;
        assert_eq!(None, snapshot.last_input_tokens);
        assert_eq!(None, snapshot.last_output_tokens);
    }
}
