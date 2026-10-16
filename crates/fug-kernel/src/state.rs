//! `RunState` / `RunOutcome` — kernel actor 의 *한 run 동안 상태* 와
//! *run 종료 결과*.
//!
//! ζ-3 가 *최소 5 필드* 시드. ζ-5b 가 *B5 → B6 hand-off* 와 *turn 식별자* 를
//! 추가:
//! - `finalized_results: Vec<FinalizedResult>` — B5 가 push, B6 가 source 순서
//!   commit 후 drain. cancel 시 *진입 시 빈 상태 유지* (B5 의 local accumulator
//!   drop 으로 N3 all-or-nothing 자동, 디자인 결정 12).
//! - `turn_idx: u32` — B7 의 `TurnEnd { turn_idx }` event 시드. 증가 시점은
//!   A2 책임 (ζ-5c).
//! - `current_tool_calls: Vec<(UnvalidatedCall, ToolCallId)>` — B4 가 추출한
//!   toolCall + LLM 이 emit 한 ToolCallId 동반 (I4 ordering 채널 식별자 보존).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use fug_types::{AgentMessage, Committed, CustomMsg, LlmRequest, Stop, ToolCallId, ToolResult};
use serde_json::Value;

use crate::typestate::call::UnvalidatedCall;

/// `KernelActor` ↔ stage 간 *공유 mailbox* — `Steer` / `FollowUp` 메시지의 FIFO
/// 큐. single-producer (`KernelActor` 의 idle dispatch + mid-run dispatch) +
/// single-consumer (B9 / A3) 라 contention 0. `Arc::clone` 으로 actor 와 state
/// 가 동일 핸들 공유. ζ-5d.
pub type Mailbox<C> = Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>;

/// kernel actor 가 한 run 동안 유지하는 *mutable 상태*.
///
/// `#[non_exhaustive]` — 후속 stage 가 새 필드 추가 시 외부 crate
/// (테스트/driver) 비파괴. 외부 crate 는 struct literal 작성 불가 —
/// `RunState::new()` (또는 `default()`) 가 유일 진입점.
///
/// # 필드 의미 (04-stages.md 참조)
///
/// - `transcript`: B1 inject_pending 이후 transcript 에 commit 된 메시지.
/// - `pending`: 다음 turn B1 에서 transcript 로 inject 될 메시지.
/// - `follow_up_queue`: Soft stop 시 A3 가 drain 하는 큐.
/// - `steering_queue`: B9 pull_steering 이 drain 하는 큐 — turn 경계 injection.
/// - `current_tool_calls`: B4 classify_assistant 가 추출한 (toolCall, ToolCallId)
///   tuple — id 보존으로 I4 ordering 채널 식별자 통일 (B5 ToolStart/ToolEnd event).
/// - `pending_llm_request`: B2 prepare_llm_context 가 set, B3 stream_assistant 가
///   `take()` 로 소비. *한 turn 안* 의 데이터 핸드오프 — Turn-Stage 표준 시그니처
///   `(state, ctx)` 일관을 유지하기 위해 stage 추가 인자 대신 state 경유.
/// - `finalized_results`: B5 의 BatchHandler 가 `finalize_into(state)` 로 push
///   (source_idx 보존), B6 가 sort + drain. cancel 시 *진입 시 빈 상태 유지*
///   (BatchHandler drop = local accumulator drop = N3 all-or-nothing).
/// - `turn_idx`: B7 의 `TurnEnd { turn_idx }` event 시드. 증가 시점은 A2 책임
///   (ζ-5c).
///
/// # Required practices
///
/// - 본 타입은 *kernel actor 내부* 에서만 mutate. broadcast/clone 비대상 —
///   `Clone` 미부여로 거대 transcript 의 부주의한 복제 방지.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_kernel::RunState;
/// use fug_types::NoCustom;
///
/// let state: RunState<NoCustom> = RunState::new();
/// assert!(state.transcript.is_empty());
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub struct RunState<C: CustomMsg> {
    /// commit 된 transcript 메시지.
    pub transcript: Vec<Committed<AgentMessage<C>>>,
    /// 다음 turn B1 에서 transcript 로 inject 될 메시지.
    pub pending: Vec<Committed<AgentMessage<C>>>,
    /// Soft stop 시 A3 가 drain 하는 follow-up mailbox. mid-run 진입 가능 —
    /// `KernelActor` 의 lock + push, A3 의 lock + pop_front. ζ-5d.
    pub follow_up_queue: Mailbox<C>,
    /// B9 pull_steering 이 drain 하는 steering mailbox. mid-run 진입 가능 —
    /// `KernelActor` 의 lock + push, B9 의 lock + drain. ζ-5d.
    pub steering_queue: Mailbox<C>,
    /// B4 가 추출한 (toolCall, ToolCallId) tuple — B5 batch 입력.
    pub current_tool_calls: Vec<(UnvalidatedCall, ToolCallId)>,
    /// B2 가 set, B3 가 `take` 로 소비하는 LlmRequest 핸드오프 슬롯.
    pub pending_llm_request: Option<LlmRequest>,
    /// B5 가 누적, B6 가 source 순서 commit. 진입 시 빈 상태 가정.
    pub finalized_results: Vec<FinalizedResult>,
    /// 현재 turn 의 index. B7 `TurnEnd { turn_idx }` event 시드.
    pub turn_idx: u32,
}

impl<C: CustomMsg> RunState<C> {
    /// 모든 컬렉션 empty 로 새 인스턴스.
    ///
    /// `#[non_exhaustive]` 우회 진입점 — 외부 crate 는 struct literal 못 쓰므로
    /// 이 생성자가 유일 시작점.
    pub fn new() -> Self {
        Self::with_transcript(Vec::new())
    }

    /// FUG-93 — *file-backed resume* 진입점. `transcript` 만 사전 주입한 채 새
    /// 인스턴스 시작. 나머지 필드는 `new()` 와 동등.
    ///
    /// `KernelCommand::Resume` 의 `setup` (A1) 자리 `state.transcript.last()` 검증
    /// 이 *preload 된 마지막 commit* 을 본다 — `User` / `ToolResult` 자리 `Ok(())`,
    /// `Assistant` 자리 `Stop::ResumeIdle` (FUG-95 — 자연 종료 후 재개, silent),
    /// 빈 자리 `Stop::InvalidResume` (진짜 invalid, Error 알림). 본 메서드는
    /// *transcript 디스크 로드 → actor state* 의 one-shot 주입 path 자리.
    pub fn with_transcript(transcript: Vec<Committed<AgentMessage<C>>>) -> Self {
        Self {
            transcript,
            pending: Vec::new(),
            follow_up_queue: Arc::new(Mutex::new(VecDeque::new())),
            steering_queue: Arc::new(Mutex::new(VecDeque::new())),
            current_tool_calls: Vec::new(),
            pending_llm_request: None,
            finalized_results: Vec::new(),
            turn_idx: 0,
        }
    }
}

/// B5 → B6 hand-off 형태 — `source_idx` 보존으로 B6 의 source-order commit 가능.
///
/// `#[non_exhaustive]` — 후속 필드 (예: terminate 신호) 추가 시 외부 crate 비파괴.
/// kernel 내부에서만 생성/접근 — driver 가 본 struct literal 작성 불가 (외부
/// 차단). 단위 테스트는 *자기 crate 안* 이라 literal 사용 가능.
///
/// # 필드 의미
///
/// - `source_idx`: B4 가 추출한 toolCall 의 *source 순서* (LLM 이 emit 한 순서).
///   B5 가 plan (Sequential/Parallel) 에 따라 *완료 순서* 와 *source 순서* 가
///   달라질 수 있으므로 보존 필수 (I4 ordering 채널).
/// - `result`: ζ-5a 의 `process_tool_call` 반환값 (`ToolResult<Value>`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FinalizedResult {
    /// B4 가 추출한 toolCall 의 source 순서.
    pub source_idx: usize,
    /// process_tool_call 의 반환 결과.
    pub result: ToolResult<Value>,
}

impl<C: CustomMsg> Default for RunState<C> {
    fn default() -> Self {
        Self::new()
    }
}

/// 한 run 의 *최종 결과* — driver 가 outcomes mpsc 로 수신.
///
/// `#[non_exhaustive]` — 후속 필드 (예: usage 합계, run_id) 추가가 외부 crate
/// 비파괴. driver 는 본 타입을 *생성하지 않음* — kernel 이 생성, driver 는
/// 패턴 매칭으로 읽음.
///
/// `Clone` 부여 — outcomes mpsc 가 *단일 consumer* 이지만, driver 가 결과를
/// *영속화 task* 와 *UI 알림 task* 등 *여러 곳* 으로 fan-out 할 때 자연. final
/// messages 가 비대해도 *run 당 1회* 라 비용 무관.
///
/// # 예시 (ζ-5c 진입 후 사용 모양)
///
/// ```rust,no_run
/// use fug_kernel::RunOutcome;
/// use fug_types::NoCustom;
///
/// fn handle(outcome: &RunOutcome<NoCustom>) {
///     let _ = &outcome.stop_reason;
///     let _ = &outcome.final_messages;
/// }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RunOutcome<C: CustomMsg> {
    /// 이 run 이 종료된 이유.
    pub stop_reason: Stop,
    /// 종료 시점 transcript 의 final messages.
    pub final_messages: Vec<Committed<AgentMessage<C>>>,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use fug_types::{AgentMessage, NoCustom, Partial, Stop, ToolCallId, ToolResult};

    use super::*;

    #[rstest]
    fn run_state_new_has_all_empty_collections() {
        // act
        let state: RunState<NoCustom> = RunState::new();

        // assert
        assert!(state.transcript.is_empty());
        assert!(state.pending.is_empty());
        assert!(state
            .follow_up_queue
            .lock()
            .expect("follow_up_queue mutex poisoned")
            .is_empty());
        assert!(state
            .steering_queue
            .lock()
            .expect("steering_queue mutex poisoned")
            .is_empty());
        assert!(state.current_tool_calls.is_empty());
    }

    #[rstest]
    fn run_state_new_initializes_mailboxes_as_empty_arc_mutex() {
        // ζ-5d: mailbox 진화 회귀 — Arc::strong_count == 1 (clone 전) + 빈 큐.
        // act
        let state: RunState<NoCustom> = RunState::new();

        // assert
        assert_eq!(1, std::sync::Arc::strong_count(&state.steering_queue));
        assert_eq!(1, std::sync::Arc::strong_count(&state.follow_up_queue));
        assert!(state
            .steering_queue
            .lock()
            .expect("steering_queue mutex poisoned")
            .is_empty());
        assert!(state
            .follow_up_queue
            .lock()
            .expect("follow_up_queue mutex poisoned")
            .is_empty());
    }

    #[rstest]
    fn run_state_new_initializes_pending_llm_request_to_none() {
        // arrange + act
        let state: RunState<NoCustom> = RunState::new();

        // assert — B2 가 set 하기 전까지 None. B3 가 take 로 소비 (ζ-4 prototype).
        assert!(state.pending_llm_request.is_none());
    }

    #[rstest]
    fn run_state_pending_llm_request_take_yields_set_value_once() {
        // arrange
        let mut state: RunState<NoCustom> = RunState::new();
        state.pending_llm_request = Some(fug_types::LlmRequest::new("mock-model"));

        // act
        let first = state.pending_llm_request.take();
        let second = state.pending_llm_request.take();

        // assert — take 는 *한 번만* Some, 두 번째는 None (B3 의 한 번 소비 패턴).
        assert!(first.is_some());
        assert!(second.is_none());
    }

    #[rstest]
    fn run_state_default_matches_new() {
        // arrange + act
        let a: RunState<NoCustom> = RunState::new();
        let b: RunState<NoCustom> = RunState::default();

        // assert — Clone 없으니 각 컬렉션 empty 여부 + scalar 동등성 확인
        assert_eq!(a.transcript.len(), b.transcript.len());
        assert_eq!(a.pending.len(), b.pending.len());
        assert_eq!(
            a.follow_up_queue
                .lock()
                .expect("follow_up_queue mutex poisoned")
                .len(),
            b.follow_up_queue
                .lock()
                .expect("follow_up_queue mutex poisoned")
                .len(),
        );
        assert_eq!(
            a.steering_queue
                .lock()
                .expect("steering_queue mutex poisoned")
                .len(),
            b.steering_queue
                .lock()
                .expect("steering_queue mutex poisoned")
                .len(),
        );
        assert_eq!(a.current_tool_calls.len(), b.current_tool_calls.len());
        assert_eq!(a.finalized_results.len(), b.finalized_results.len());
        assert_eq!(a.turn_idx, b.turn_idx);
    }

    #[rstest]
    fn run_state_with_transcript_preloads_transcript_only() {
        // FUG-93: file-backed resume path — spawn 시 actor 의 state.transcript 에
        // *디스크 로드된 transcript* 사전 주입. 나머지 필드는 RunState::new() 와 동등
        // (pending / mailbox / current_tool_calls / finalized_results / turn_idx 모두
        // 빈 상태) — 그래야 KernelCommand::Resume 의 setup.transcript.last() 검증이
        // *preload 된 last commit* 을 본다.
        // arrange — User commit 2개 (last() = User 자리 = Resume 검증 PASS path).
        let prior_user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let latest_user = Partial(AgentMessage::<NoCustom>::User("again".into())).commit();

        // act
        let state: RunState<NoCustom> =
            RunState::with_transcript(vec![prior_user.clone(), latest_user.clone()]);

        // assert — transcript 만 채움, 나머지는 RunState::new() 동등.
        assert_eq!(2, state.transcript.len());
        assert!(state.pending.is_empty());
        assert!(state.current_tool_calls.is_empty());
        assert!(state.finalized_results.is_empty());
        assert_eq!(0, state.turn_idx);
        assert!(state.pending_llm_request.is_none());
        assert!(
            state
                .follow_up_queue
                .lock()
                .expect("follow_up_queue mutex poisoned")
                .is_empty()
        );
        assert!(
            state
                .steering_queue
                .lock()
                .expect("steering_queue mutex poisoned")
                .is_empty()
        );
    }

    #[rstest]
    fn run_state_with_transcript_empty_matches_new() {
        // FUG-93: 빈 Vec preload 자리 — `--resume <id>` 진입했으나 jsonl 부재 / empty
        // session 자리. RunState::new() 와 *동등* state — 이후 idle.resume() 자리
        // setup.transcript.last() = None → Stop::InvalidResume 자연 흐름.
        // arrange + act
        let state: RunState<NoCustom> = RunState::with_transcript(Vec::new());
        let baseline: RunState<NoCustom> = RunState::new();

        // assert — 모든 필드 baseline 동등.
        assert_eq!(baseline.transcript.len(), state.transcript.len());
        assert_eq!(baseline.pending.len(), state.pending.len());
        assert_eq!(baseline.current_tool_calls.len(), state.current_tool_calls.len());
        assert_eq!(baseline.finalized_results.len(), state.finalized_results.len());
        assert_eq!(baseline.turn_idx, state.turn_idx);
    }

    #[rstest]
    fn run_state_new_initializes_finalized_results_empty_and_turn_idx_zero() {
        // ζ-5b: B5 → B6 hand-off slot + B7 의 TurnEnd event 의 turn_idx 시드.
        // act
        let state: RunState<NoCustom> = RunState::new();

        // assert
        assert!(state.finalized_results.is_empty());
        assert_eq!(0, state.turn_idx);
    }

    #[rstest]
    fn run_state_current_tool_calls_holds_tuple_of_call_and_id() {
        // ζ-5b: ToolCallId 보존을 위해 (UnvalidatedCall, ToolCallId) tuple.
        // arrange
        let mut state: RunState<NoCustom> = RunState::new();
        let call = UnvalidatedCall {
            tool_name: "echo".into(),
            raw_args: r#"{}"#.into(),
        };
        let id = ToolCallId("c_1".into());

        // act
        state.current_tool_calls.push((call.clone(), id.clone()));

        // assert
        assert_eq!(1, state.current_tool_calls.len());
        assert_eq!(call.tool_name, state.current_tool_calls[0].0.tool_name);
        assert_eq!(id, state.current_tool_calls[0].1);
    }

    #[rstest]
    fn run_state_finalized_results_accepts_finalized_result_struct() {
        // ζ-5b: FinalizedResult { source_idx, result } 가 B5 → B6 hand-off 형태.
        // arrange
        let mut state: RunState<NoCustom> = RunState::new();
        let result = ToolResult {
            call_id: ToolCallId("c_1".into()),
            details: json!({"ok": true}),
            is_error: false,
        };

        // act
        state.finalized_results.push(FinalizedResult {
            source_idx: 0,
            result,
        });

        // assert
        assert_eq!(1, state.finalized_results.len());
        assert_eq!(0, state.finalized_results[0].source_idx);
        assert_eq!(json!({"ok": true}), state.finalized_results[0].result.details);
    }

    #[rstest]
    fn run_state_pending_accepts_committed_user_message() {
        // arrange — kernel 내부 시점 가정 (자기 crate 라 모든 mutate 가능)
        let mut state: RunState<NoCustom> = RunState::new();
        let msg = Partial(AgentMessage::User("hi".into())).commit();

        // act
        state.pending.push(msg);

        // assert
        assert_eq!(1, state.pending.len());
    }

    #[rstest]
    fn run_outcome_holds_stop_reason_and_messages() {
        // arrange
        let outcome = RunOutcome::<NoCustom> {
            stop_reason: Stop::NoToolCalls,
            final_messages: Vec::new(),
        };

        // act + assert
        assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
        assert!(outcome.final_messages.is_empty());
    }

    #[rstest]
    fn run_outcome_clone_preserves_fields() {
        // arrange
        let outcome = RunOutcome::<NoCustom> {
            stop_reason: Stop::AllToolsTerminate,
            final_messages: vec![Partial(AgentMessage::User("x".into())).commit()],
        };

        // act
        let cloned = outcome.clone();

        // assert
        assert!(matches!(cloned.stop_reason, Stop::AllToolsTerminate));
        assert_eq!(1, cloned.final_messages.len());
    }
}
