//! Run-Stage (Level A) — 4 개 stage 의 *3 단계 직선 합성*.
//!
//! # 4 Stage 순서표 + Stop 발사 분포
//!
//! | # | stage | 책임 | 발사 가능 Stop |
//! |---|---|---|---|
//! | A1 | setup | RunState init + AgentStart event | InvalidResume, ResumeIdle, ExternalAbort |
//! | A2 | run_turn_loop | run_turn 반복 + TurnStart emit + turn_idx 증가 | (run_turn 의 모든 Stop pass-through) |
//! | A3 | inline | Hard/Soft 분기 + follow_up_queue check | (재진입 또는 break) |
//! | A4 | finalize | RunOutcome 생성 + AgentEnd event | 없음 (반환 RunOutcome) |
//!
//! **8 종 Stop variant 의 production path** 분포:
//! - `InvalidResume`: A1 (빈 transcript / 손상 자리 — 진짜 invalid)
//! - `ResumeIdle`: A1 (마지막 = Assistant — 자연 종료 후 재개, FUG-95)
//! - `StopAfterTurn`: B8
//! - `StreamError` / `StreamAborted`: B3
//! - `ExternalAbort`: B1/B2/B5/B6/B8/B9 + A1
//! - `NoToolCalls`: B4
//! - `AllToolsTerminate`: B6 (placeholder false 고정 — terminate consensus 신호
//!   source 는 η-1 chat driver 책임)
//!
//! # mid-run Steer 의 현 시점 상태
//!
//! KernelActor 는 pipeline 실행 중 *Steer / FollowUp / UpdateConfig* 명령을
//! *drop* (디자인 결정 5). 진정 *turn-boundary 적용* 은 후속 task (mid-run
//! mailbox 도입) 책임. I5 의 *turn-boundary injection* 의미는 *run boundary*
//! 로 본 시점 완화. η-1 chat driver 진입 *전* 완결 권장.
//!
//! # Run-Stage 작성 표준
//!
//! 1. **시그니처 표준**: `pub async fn` + `state + ctx + ...`. A1 은 `cmd`, A4 는
//!    `stop` 추가. Turn-Stage 와 달리 *additional args* 허용 — *control flow 정보*
//!    명시 의도.
//! 2. **stream 반환 0**: A-stage 는 *event 직접 emit* (`ctx.events.send(...)`).
//!    `BoxStream<StageItem>` 사용 안 함.
//! 3. **cancel 체크 위치**: A1/A4 진입 직후 1 회 polling. A2 는 *cancel 위임*
//!    (run_turn 내부 stage 가 polling, 디자인 결정 3).
//! 4. **state mutate 책임 분배**: A1 = pending set + transcript 검증. A2 = turn_idx
//!    증가. A3 inline = follow_up pop + pending push. A4 = mutate 0. *transcript
//!    직접 mutate* 는 *Turn-Stage 만* (B1/B3/B6).
//! 5. **A-stage public surface 안정성**: A1/A2/A4 + run_a_pipeline 모두 root
//!    re-export — η-1 driver / 통합 테스트 직접 호출 케이스 있음 (B-stage 와 다른
//!    정책, 디자인 결정 4).

pub mod finalize;
pub mod setup;
pub mod turn_loop;

pub use finalize::finalize;
pub use setup::setup;
pub use turn_loop::run_turn_loop;

use fug_types::CustomMsg;

use crate::command::KernelCommand;
use crate::stage::StageCtx;
use crate::state::{RunOutcome, RunState};

/// Run-Stage 4 의 *3 단계 직선 합성* — A1 → loop(A2 + A3 inline) → A4.
///
/// # 분기 의미
///
/// - A1 `Err(stop)` → A2/A3 건너뛰고 A4 직행.
/// - A2 가 Stop 반환 → A3 inline:
///   - `stop.is_hard()` 또는 `state.follow_up_queue.is_empty()` → break + A4.
///   - 그 외 → `follow_up_queue.pop_front()` → `pending.push(msg)` → A2 재진입.
///
/// design ref: `docs/concept/04-stages.md § "Stop 분기 (A3)"`.
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::{run_a_pipeline, KernelCommand, RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(ctx: StageCtx<'_, NoCustom>) {
/// let mut state: RunState<NoCustom> = RunState::new();
/// let cmd = KernelCommand::Start { prompts: Vec::new() };
/// let _outcome = run_a_pipeline(&mut state, &ctx, cmd).await;
/// # }
/// ```
pub async fn run_a_pipeline<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    cmd: KernelCommand<C>,
) -> RunOutcome<C> {
    if let Err(stop) = setup(state, ctx, cmd).await {
        return finalize(state, ctx, stop).await;
    }
    let final_stop = loop {
        let stop = run_turn_loop(state, ctx).await;
        // single-lock atomic — Hard stop 시 *큐 변화 0* + Soft 시 1 개 pop.
        // 디자인 결정 3 (ζ-5d).
        let popped = {
            let mut queue = state
                .follow_up_queue
                .lock()
                .expect("follow_up_queue mutex poisoned");
            if stop.is_hard() {
                None
            } else {
                queue.pop_front()
            }
        };
        match popped {
            None => break stop,
            Some(msg) => state.pending.push(msg),
        }
    };
    finalize(state, ctx, final_stop).await
}
