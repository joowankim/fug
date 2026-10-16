//! B6 Turn-Stage — finalized_results 를 source 순서 commit + terminate consensus 평가.
//!
//! design ref: `docs/concept/04-stages.md § B6`.
//!
//! # Required practices
//!
//! - I4 ordering: B5 가 completion 순서로 push 했을 수 있으므로 *source_idx
//!   기준 sort* 후 commit. source 순서 = LLM 이 emit 한 toolCall 순서.
//! - I2 commit-by-event: ToolResult 는 `Partial::commit()` 만 transcript 진입.
//! - transcript mutation 자리 (B1/B3/B6 만 — Required practices 7).
//! - I7 closed termination: terminate consensus 합의 시 `Stop::AllToolsTerminate`
//!   (Soft) — A3 가 follow-up 큐 확인 후 분기.
//!
//! # terminate consensus 의 현 시점 (디자인 결정 4)
//!
//! `evaluate_terminate_consensus` 는 *placeholder = 항상 false*. 실 신호 source
//! (`Tool::is_terminate()` 메타데이터 또는 ToolResult 의 새 필드) 는 η-1 chat
//! driver 에서 결정. 본 task 의 인프라 자리만 박는다.
//!
//! # `ToolResult<Value>` → `ToolResult<String>` 변환
//!
//! transcript 의 `AgentMessage::ToolResult(ToolResult<String>)` 는 *erased
//! form*. 본 stage 에서 `details: Value → String` (raw JSON) 으로 압축.

use async_stream::stream;
use fug_types::{AgentMessage, CustomMsg, Partial, Stop, ToolResult};
use futures::stream::BoxStream;

use crate::stage::{StageCtx, StageItem};
use crate::state::{FinalizedResult, RunState};

/// `state.finalized_results` 를 source 순서 sort → 각 결과를 `AgentMessage::ToolResult`
/// 로 변환 + transcript push + `Commit` yield. consensus 합의 시 `Stop::AllToolsTerminate`.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::commit_tool_results};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     commit_tool_results(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn commit_tool_results<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // cross-yield borrow 회피: finalized_results 는 진입 전 owned 추출 + sort.
    let mut results = std::mem::take(&mut state.finalized_results);
    results.sort_by_key(|r| r.source_idx);
    // transcript 는 mut borrow 로 generator capture (B1 패턴 정합).
    let transcript = &mut state.transcript;
    Box::pin(stream! {
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        // consensus 평가 — 현 시점 placeholder = 항상 false.
        let consensus = evaluate_terminate_consensus(&results);
        for finalized in results {
            // ToolResult<Value> → ToolResult<String> (transcript erased form).
            let erased = ToolResult {
                call_id: finalized.result.call_id,
                details: finalized.result.details.to_string(),
                is_error: finalized.result.is_error,
            };
            let committed = Partial(AgentMessage::ToolResult(erased)).commit();
            transcript.push(committed.clone());
            yield StageItem::Commit(committed);
        }
        if consensus {
            yield StageItem::Stop(Stop::AllToolsTerminate);
        }
    })
}

/// 모든 도구가 *terminate* 신호를 보낸 합의 평가.
///
/// 본 시점 *placeholder = 항상 false*. terminate 신호 source 는 후속 task
/// (η-1 chat driver) 에서 결정 — `Tool::is_terminate()` 메타데이터 또는 ToolResult
/// 의 새 필드 도입. 본 task 의 인프라 자리만 박는다.
fn evaluate_terminate_consensus(_results: &[FinalizedResult]) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, ToolCallId};
    use serde_json::json;

    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    fn finalized(source_idx: usize, call_id: &str) -> FinalizedResult {
        FinalizedResult {
            source_idx,
            result: ToolResult {
                call_id: ToolCallId(call_id.into()),
                details: json!({"src": source_idx}),
                is_error: false,
            },
        }
    }

    #[tokio::test]
    async fn commit_tool_results_sorts_by_source_idx_before_commit() {
        // ζ-5b: B5 가 completion 순서로 push 했어도 B6 가 source 순서로 sort 후 commit.
        // arrange — source_idx 2, 0, 1 순으로 push (shuffled).
        let (harness, _events_rx, mut commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.finalized_results.push(finalized(2, "c3"));
        state.finalized_results.push(finalized(0, "c1"));
        state.finalized_results.push(finalized(1, "c2"));
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            commit_tool_results(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + transcript 3 (source 순서) + commits 3 (source 순서).
        assert!(matches!(result, Ok(())));
        assert_eq!(3, state.transcript.len());
        // transcript 의 ToolResult 가 source 순서 c1/c2/c3.
        let ids: Vec<String> = state
            .transcript
            .iter()
            .map(|c| match c.get() {
                AgentMessage::ToolResult(r) => r.call_id.0.clone(),
                _ => panic!("expected ToolResult"),
            })
            .collect();
        assert_eq!(vec!["c1", "c2", "c3"], ids);
        // commits 도 동일 순서.
        let mut received_ids = Vec::new();
        while let Ok(c) = commits_rx.try_recv() {
            match c.get() {
                AgentMessage::ToolResult(r) => received_ids.push(r.call_id.0.clone()),
                _ => panic!("expected ToolResult commit"),
            }
        }
        assert_eq!(vec!["c1", "c2", "c3"], received_ids);
        // finalized_results 는 take 로 비워짐.
        assert!(state.finalized_results.is_empty());
    }

    #[tokio::test]
    async fn commit_tool_results_consensus_placeholder_false_yields_no_terminate_stop() {
        // ζ-5b: 디자인 결정 4 — evaluate_terminate_consensus 가 항상 false →
        // AllToolsTerminate yield 안 함. 모든 결과가 *false 같은 종류* 도 false.
        // arrange — 2 finalized.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.finalized_results.push(finalized(0, "c1"));
        state.finalized_results.push(finalized(1, "c2"));
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            commit_tool_results(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) — consensus = false 이므로 Stop yield 0.
        assert!(matches!(result, Ok(())));
    }

    #[tokio::test]
    async fn commit_tool_results_empty_finalized_natural_end() {
        // ζ-5b: finalized 0 → for loop 0 iteration + consensus false → 자연 종료.
        // 현실 시나리오: 모든 도구 cancel skip (그러나 그 경우 B5 가 ExternalAbort
        // 발사 → B6 진입 안 함). 본 회귀는 *방어적 인프라* 회귀.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            commit_tool_results(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + transcript 변화 0.
        assert!(matches!(result, Ok(())));
        assert!(state.transcript.is_empty());
    }

    #[tokio::test]
    async fn commit_tool_results_cancel_pre_yields_external_abort() {
        // ζ-5b: 진입 전 cancel → Stop::ExternalAbort. transcript 미push.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.finalized_results.push(finalized(0, "c1"));
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            commit_tool_results(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + transcript 빈 상태.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.transcript.is_empty());
    }
}
