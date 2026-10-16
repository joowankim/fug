//! B5 Turn-Stage — toolCall batch 실행. plan = Sequential | Parallel. all-or-nothing abort.
//!
//! design ref: `docs/concept/04-stages.md § B5`.
//!
//! # 구조 — handler/helper 분리 (디자인 결정 13)
//!
//! `stream_assistant` 의 *제어 흐름 골격 + 분기 의미 분리* 패턴을 차용.
//! `tool_batch` 본체는 *cancel pre-check + plan 분기 + helper 호출* 만.
//! 분기 의미는:
//! - `BatchHandler` (sync) — ToolStart/ToolEnd event 생성 + local accumulator
//!   push + `finalize_into(state)` 1 회 쓰기. **pure sync** 라 동기 `#[test]`
//!   로 분기 단위 테스트.
//! - `execute_sequential` / `execute_parallel` — 각자 `BoxStream<StageItem<C>>`
//!   반환. `process_tool_call.await` 호출 + BatchHandler 호출 분배. async 골격만.
//!
//! Commit 6 시점: `execute_sequential` + `tool_batch` 본체 (Parallel arm 은
//! `todo!()` — Commit 7 에서 채움).
//!
//! # Required practices
//!
//! - I4 ordering: ToolStart event 는 *source 순서*. ToolEnd 는 plan 에 따라
//!   (Sequential = source / Parallel = completion). BatchHandler 의 `source_idx`
//!   보존이 B6 source-order commit 의 *기반*.
//! - I9 sequential contagion: 한 toolCall 의 *cancel 발동 후* 미실행 toolCall 은
//!   *skip*. 진행 중 toolCall 은 ζ-5a 의 cancel_grace 정합으로 종료.
//! - N3 all-or-nothing: cancel 발동 시 *BatchHandler drop* 으로 commit 0 보장
//!   (state.finalized_results 는 *진입 시 빈 상태 가정* + `finalize_into` 호출
//!   시점에만 쓰기). B6 는 진입조차 안 함.
//! - cross-yield borrow 회피 (디자인 결정 12): state 의 mut field 는 *진입 전*
//!   `mem::take` 만, *진입 후* mut borrow 0. 누적은 *BatchHandler.local*, 종료
//!   직전 `finalize_into(state)` 1 회 쓰기.
//! - Stop 발사: `Stop::ExternalAbort` 1 종 (cancel). 다른 변환은 본 stage 책임 외 —
//!   tool 결과는 `ToolResult { is_error }` 데이터화 (ζ-5a 의 finalize 가 보장).

use std::marker::PhantomData;

use async_stream::stream;
use fug_types::{AgentEvent, CustomMsg, Stop, ToolCallId, ToolOutcome, ToolResult};
use futures::stream::{BoxStream, FuturesUnordered};
use futures::StreamExt;
use serde_json::Value;

use crate::config::ToolExecutionMode;
use crate::stage::tool::{process_tool_call, ProcessToolCtx};
use crate::stage::{StageCtx, StageItem};
use crate::state::{FinalizedResult, RunState};
use crate::typestate::call::UnvalidatedCall;

/// pure sync handler — *이벤트 생성 + local accumulator push + finalize 쓰기* 책임.
///
/// `stream_assistant` 의 `StreamAssistantState` 와 정합 패턴. handler 메서드가
/// pure sync 라 동기 `#[test]` 만으로 분기 단위 테스트 가능. async 호출 분배는
/// helper (`execute_sequential` / `execute_parallel`) 가 책임.
///
/// `PhantomData<C>` 가 필요한 이유: `record` / `tool_start_event` 가 `AgentEvent<C>`
/// 를 반환 — `C` type parameter 가 *반환 타입에 등장* 하지만 *필드에 0* 이라
/// Rust 가 unused generic 으로 거부. PhantomData 가 *type relation* 만 표현
/// (런타임 크기 0).
pub(super) struct BatchHandler<C: CustomMsg> {
    local: Vec<FinalizedResult>,
    _marker: PhantomData<C>,
}

impl<C: CustomMsg> BatchHandler<C> {
    /// 빈 accumulator + 예상 capacity 로 초기화.
    pub(super) fn new(cap: usize) -> Self {
        Self {
            local: Vec::with_capacity(cap),
            _marker: PhantomData,
        }
    }

    /// ToolStart event 생성 (source 순서 emit 시점에 호출). static fn — handler
    /// 인스턴스 없이도 호출 가능 (Parallel preflight 분기에서 사용).
    pub(super) fn tool_start_event(call: &UnvalidatedCall, id: &ToolCallId) -> AgentEvent<C> {
        AgentEvent::ToolStart {
            call_id: id.clone(),
            name: call.tool_name.clone(),
            arguments: call.raw_args.clone(),
        }
    }

    /// 결과 누적 + ToolEnd event 생성 (FUG-91). source_idx 보존이 B6
    /// source-order commit 의 기반.
    ///
    /// `ToolResult { is_error, details }` 의 errors-as-data 자리 `ToolOutcome`
    /// enum 으로 외부 표면화 — `is_error: true` 시 `details.to_string()` 자리
    /// raw JSON payload 통과 (Korean text 자리 변환은 Application 책임).
    pub(super) fn record(
        &mut self,
        source_idx: usize,
        id: ToolCallId,
        result: ToolResult<Value>,
    ) -> AgentEvent<C> {
        let outcome = if result.is_error {
            ToolOutcome::Err {
                summary: result.details.to_string(),
            }
        } else {
            ToolOutcome::Ok
        };
        self.local.push(FinalizedResult { source_idx, result });
        AgentEvent::ToolEnd {
            call_id: id,
            outcome,
        }
    }

    /// 정상 종료 path — state 에 1 회 쓰기. self 소비 (다중 finalize 차단).
    pub(super) fn finalize_into(self, state: &mut RunState<C>) {
        state.finalized_results = self.local;
    }
}

/// Parallel 분기 — 모든 ToolStart 를 source 순서 *먼저* emit (preflight sequential)
/// 후 `FuturesUnordered` 로 동일 task 안 multiplex. `JoinSet::spawn` 의 `'static`
/// 요구 회피 (디자인 결정 3).
pub(super) fn execute_parallel<'a, C: CustomMsg>(
    calls: Vec<(UnvalidatedCall, ToolCallId)>,
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    process_ctx: ProcessToolCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    Box::pin(stream! {
        let mut h = BatchHandler::<C>::new(calls.len());
        let mut fs: FuturesUnordered<_> = FuturesUnordered::new();
        // preflight: ToolStart 를 source 순서 먼저 emit + future spawn.
        for (source_idx, (call, call_id)) in calls.into_iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                // h + fs drop = N3 all-or-nothing.
                yield StageItem::Stop(Stop::ExternalAbort);
                return;
            }
            yield StageItem::Event(BatchHandler::<C>::tool_start_event(&call, &call_id));
            let ctx_ref = &process_ctx;
            fs.push(async move {
                let r = process_tool_call(call, call_id.clone(), ctx_ref).await;
                (source_idx, call_id, r)
            });
        }
        // ToolEnd 는 completion 순서.
        while let Some((source_idx, call_id, result)) = fs.next().await {
            if ctx.cancel.is_cancelled() {
                // 남은 fs drop → all-or-nothing.
                yield StageItem::Stop(Stop::ExternalAbort);
                return;
            }
            yield StageItem::Event(h.record(source_idx, call_id, result));
        }
        h.finalize_into(state);
    })
}

/// Sequential 분기 — 직전 toolCall 완료 후 다음 ToolStart emit (UI 진행 표시 가독성).
pub(super) fn execute_sequential<'a, C: CustomMsg>(
    calls: Vec<(UnvalidatedCall, ToolCallId)>,
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    process_ctx: ProcessToolCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    Box::pin(stream! {
        let mut h = BatchHandler::<C>::new(calls.len());
        for (source_idx, (call, call_id)) in calls.into_iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                // h drop = N3 all-or-nothing. state.finalized_results 진입 시 빈 상태 유지.
                yield StageItem::Stop(Stop::ExternalAbort);
                return;
            }
            yield StageItem::Event(BatchHandler::<C>::tool_start_event(&call, &call_id));
            let result = process_tool_call(call, call_id.clone(), &process_ctx).await;
            yield StageItem::Event(h.record(source_idx, call_id, result));
        }
        h.finalize_into(state);
    })
}

/// B5 본체 — *cancel pre + plan 분기 + helper 호출* 만.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::tool_batch};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     tool_batch(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn tool_batch<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    let calls = std::mem::take(&mut state.current_tool_calls);
    let plan = ctx.config.default_tool_execution;
    let process_ctx = ProcessToolCtx::from(ctx);
    match plan {
        ToolExecutionMode::Sequential => execute_sequential(calls, state, ctx, process_ctx),
        ToolExecutionMode::Parallel => execute_parallel(calls, state, ctx, process_ctx),
    }
}

#[cfg(test)]
mod tests {
    use fug_types::{NoCustom, ToolError};
    use serde_json::json;

    use crate::stage::drive_stage;
    use crate::testing::{EchoTool, MockTool, StageHarness};
    use crate::tool::ToolRegistry;

    use super::*;

    // ── BatchHandler sync 단위 테스트 (디자인 결정 13) ──────────────────

    #[test]
    fn batch_handler_tool_start_event_carries_call_name_and_args() {
        // ζ-5b: static fn 회귀. AgentEvent::ToolStart { call_id, name, arguments } shape.
        // arrange
        let call = UnvalidatedCall {
            tool_name: "echo".into(),
            raw_args: r#"{"k":"v"}"#.into(),
        };
        let id = ToolCallId("c_a".into());

        // act
        let ev: AgentEvent<NoCustom> = BatchHandler::<NoCustom>::tool_start_event(&call, &id);

        // assert
        match ev {
            AgentEvent::ToolStart {
                call_id,
                name,
                arguments,
            } => {
                assert_eq!("c_a", call_id.0);
                assert_eq!("echo", name);
                assert_eq!(r#"{"k":"v"}"#, arguments);
            }
            other => panic!("expected ToolStart, got {other:?}"),
        }
    }

    #[test]
    fn batch_handler_record_appends_finalized_result_with_source_idx_and_returns_tool_end_event() {
        // ζ-5b: record 가 local.push + ToolEnd event 반환.
        // FUG-91 Q4 — is_error=false 자리 ToolOutcome::Ok 발화.
        // arrange
        let mut h = BatchHandler::<NoCustom>::new(2);
        let result = ToolResult {
            call_id: ToolCallId("c_b".into()),
            details: json!({"ok": true}),
            is_error: false,
        };

        // act
        let ev = h.record(3, ToolCallId("c_b".into()), result);

        // assert — local 에 push (source_idx=3 보존), event = ToolEnd { call_id, outcome=Ok }.
        assert_eq!(1, h.local.len());
        assert_eq!(3, h.local[0].source_idx);
        assert!(!h.local[0].result.is_error);
        match ev {
            AgentEvent::ToolEnd { call_id, outcome } => {
                assert_eq!("c_b", call_id.0);
                assert_eq!(ToolOutcome::Ok, outcome);
            }
            other => panic!("expected ToolEnd, got {other:?}"),
        }
    }

    #[test]
    fn batch_handler_record_with_is_error_true_yields_tool_end_outcome_err_with_details_json() {
        // FUG-91 Q5 — is_error=true 자리 ToolOutcome::Err { summary } 발화,
        // summary 는 result.details 의 `to_string()` (raw JSON payload 통과).
        // arrange
        let mut h = BatchHandler::<NoCustom>::new(1);
        let result = ToolResult {
            call_id: ToolCallId("c_e".into()),
            details: json!({"error": "execution", "msg": "boom"}),
            is_error: true,
        };

        // act
        let ev = h.record(0, ToolCallId("c_e".into()), result);

        // assert
        match ev {
            AgentEvent::ToolEnd { call_id, outcome } => {
                assert_eq!("c_e", call_id.0);
                match outcome {
                    ToolOutcome::Err { summary } => {
                        // raw JSON payload — kernel 은 Korean text 부재, Application 책임.
                        let parsed: Value = serde_json::from_str(&summary)
                            .expect("summary must be valid JSON");
                        assert_eq!(json!({"error": "execution", "msg": "boom"}), parsed);
                    }
                    other => panic!("expected Err variant, got {other:?}"),
                }
            }
            other => panic!("expected ToolEnd, got {other:?}"),
        }
    }

    #[test]
    fn batch_handler_finalize_into_writes_to_state_finalized_results() {
        // ζ-5b: finalize_into 가 self 소비 + state.finalized_results = local 1 회 쓰기.
        // arrange
        let mut h = BatchHandler::<NoCustom>::new(1);
        h.record(
            0,
            ToolCallId("c".into()),
            ToolResult {
                call_id: ToolCallId("c".into()),
                details: json!({"x": 1}),
                is_error: false,
            },
        );
        let mut state: RunState<NoCustom> = RunState::new();
        assert!(state.finalized_results.is_empty());

        // act
        h.finalize_into(&mut state);

        // assert
        assert_eq!(1, state.finalized_results.len());
        assert_eq!(0, state.finalized_results[0].source_idx);
    }

    // ── execute_sequential async 단위 테스트 ─────────────────────────

    fn call(name: &str, id: &str) -> (UnvalidatedCall, ToolCallId) {
        (
            UnvalidatedCall {
                tool_name: name.into(),
                raw_args: r#"{}"#.into(),
            },
            ToolCallId(id.into()),
        )
    }

    #[tokio::test]
    async fn execute_sequential_three_tools_emit_start_end_pairs_in_source_order() {
        // ζ-5b: 3 tool Sequential — ToolStart/ToolEnd source 순서 + finalized 3.
        // arrange — Echo 3 toolCall.
        let mut tools = ToolRegistry::new();
        tools.register(EchoTool);
        let (harness, mut events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("echo", "c1"), call("echo", "c2"), call("echo", "c3")];
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let result = drive_stage(
            execute_sequential(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + finalized.len()==3 + source_idx 0/1/2.
        assert!(matches!(result, Ok(())));
        assert_eq!(3, state.finalized_results.len());
        for (i, r) in state.finalized_results.iter().enumerate() {
            assert_eq!(i, r.source_idx);
        }
        // 6 event = (ToolStart + ToolEnd) × 3, source 순서.
        let mut events = Vec::new();
        while let Ok(ev) = events_rx.try_recv() {
            events.push(ev);
        }
        assert_eq!(6, events.len());
        let starts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolStart { call_id, .. } => Some(call_id.0.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(vec!["c1", "c2", "c3"], starts);
        let ends: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolEnd { call_id, .. } => Some(call_id.0.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(vec!["c1", "c2", "c3"], ends);
    }

    #[tokio::test]
    async fn execute_sequential_first_tool_failure_continues_to_next_tool() {
        // ζ-5b: ToolError 는 Stop 아닌 ToolResult(is_error=true) 데이터화 — 후속 진행.
        // arrange — first = fail tool, second = echo.
        let fail_tool: MockTool<Value, Value> =
            MockTool::new("fail", |_a| async {
                Err::<Value, _>(ToolError::Execution {
                    msg: "boom".into(),
                })
            });
        let mut tools = ToolRegistry::new();
        tools.register(fail_tool);
        tools.register(EchoTool);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("fail", "c1"), call("echo", "c2")];
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let result = drive_stage(
            execute_sequential(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) (Stop 없음) + finalized 2 (첫 = is_error, 둘째 = success).
        assert!(matches!(result, Ok(())));
        assert_eq!(2, state.finalized_results.len());
        assert!(state.finalized_results[0].result.is_error);
        assert!(!state.finalized_results[1].result.is_error);
    }

    // ── execute_parallel async 단위 테스트 ─────────────────────────

    #[tokio::test]
    async fn execute_parallel_three_tools_emit_all_starts_in_source_order_before_any_end() {
        // ζ-5b: Parallel = preflight ToolStart 3 (source 순서) → completion 후 ToolEnd 3.
        // arrange — Echo 3 toolCall.
        let mut tools = ToolRegistry::new();
        tools.register(EchoTool);
        let (harness, mut events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("echo", "c1"), call("echo", "c2"), call("echo", "c3")];
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let result = drive_stage(
            execute_parallel(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + finalized 3.
        assert!(matches!(result, Ok(())));
        assert_eq!(3, state.finalized_results.len());

        // event 시퀀스: ToolStart 3 (source 순서) → ToolEnd 3 (completion 순서).
        let mut events = Vec::new();
        while let Ok(ev) = events_rx.try_recv() {
            events.push(ev);
        }
        assert_eq!(6, events.len());
        // 처음 3 = ToolStart, source 순서 c1/c2/c3.
        let start_ids: Vec<String> = events[..3]
            .iter()
            .map(|e| match e {
                AgentEvent::ToolStart { call_id, .. } => call_id.0.clone(),
                other => panic!("expected ToolStart in preflight, got {other:?}"),
            })
            .collect();
        assert_eq!(vec!["c1", "c2", "c3"], start_ids);
        // 다음 3 = ToolEnd (completion 순서 — Echo 는 즉시 종료라 deterministic 추정,
        // 그러나 정확한 순서는 보장 안 함 — 집합 비교).
        let mut end_ids: Vec<String> = events[3..]
            .iter()
            .map(|e| match e {
                AgentEvent::ToolEnd { call_id, .. } => call_id.0.clone(),
                other => panic!("expected ToolEnd in completion, got {other:?}"),
            })
            .collect();
        end_ids.sort();
        assert_eq!(vec!["c1", "c2", "c3"], end_ids);
    }

    #[tokio::test]
    async fn execute_parallel_finalized_results_preserve_source_idx() {
        // ζ-5b: completion 순서와 무관하게 source_idx 0/1/2 가 보존.
        // arrange — 3 Echo (id 가 source 식별자).
        let mut tools = ToolRegistry::new();
        tools.register(EchoTool);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("echo", "c1"), call("echo", "c2"), call("echo", "c3")];
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let _ = drive_stage(
            execute_parallel(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — 모든 source_idx 0/1/2 가 보존 (순서는 completion-dependent 라 집합).
        assert_eq!(3, state.finalized_results.len());
        let mut source_indices: Vec<usize> = state
            .finalized_results
            .iter()
            .map(|r| r.source_idx)
            .collect();
        source_indices.sort();
        assert_eq!(vec![0, 1, 2], source_indices);
    }

    #[tokio::test]
    async fn execute_parallel_cancel_mid_yields_external_abort_with_empty_finalized() {
        // ζ-5b: cancel pre-set → 첫 preflight iteration 의 cancel check 가 catch.
        // BatchHandler + FuturesUnordered drop → state.finalized_results 빈 상태 유지.
        let mut tools = ToolRegistry::new();
        tools.register(EchoTool);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("echo", "c1"), call("echo", "c2")];
        harness.cancel.cancel();
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let result = drive_stage(
            execute_parallel(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + finalized 빈 상태.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.finalized_results.is_empty());
    }

    #[tokio::test]
    async fn execute_sequential_cancel_mid_yields_external_abort_with_empty_finalized() {
        // ζ-5b: cancel pre-set → 첫 iteration 의 cancel check 가 catch.
        // BatchHandler drop → state.finalized_results 빈 상태 유지 (N3 all-or-nothing).
        let mut tools = ToolRegistry::new();
        tools.register(EchoTool);
        let (harness, _events_rx, _commits_rx) = StageHarness::with_tools(tools);
        let mut state: RunState<NoCustom> = RunState::new();
        let calls = vec![call("echo", "c1"), call("echo", "c2")];
        harness.cancel.cancel();
        let ctx = harness.ctx();
        let process_ctx = ProcessToolCtx::from(&ctx);

        // act
        let result = drive_stage(
            execute_sequential(calls, &mut state, &ctx, process_ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + finalized_results.is_empty() (디자인 결정 12).
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.finalized_results.is_empty());
    }
}
