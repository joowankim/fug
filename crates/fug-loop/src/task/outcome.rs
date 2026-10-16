//! `TaskOutcome<C>` — kernel `RunOutcome` + `Extractor` 결과 합성 struct.
//!
//! T-5 결정의 산물. routing task 가 outcome 수신 시 `Extractor::extract` 적용 →
//! `TaskOutcome { run_outcome, extracted }` 합성 → `ActiveTask::outcome` 반환.
//!
//! pub field 직접 접근 — *얕은 record*. method 없음 (§ 7 자가 설명 코드).
//!
//! `#[non_exhaustive]` — 후속 (e.g., `metadata` / `usage` 등) variant 추가 호환.

use fug_kernel::RunOutcome;
use fug_types::CustomMsg;

/// task run 의 최종 결과.
///
/// kernel 의 [`RunOutcome`] (transcript + stop_reason) + extractor 가 추출한
/// 결과 텍스트의 *얇은 record*.
///
/// # 예시
///
/// ```
/// # async fn doc(outcome: fug_loop::task::TaskOutcome<fug_types::NoCustom>) {
/// // 정상 종료 시 extracted 는 보통 Some(text). abort / 비정상 시 None 가능.
/// if let Some(text) = &outcome.extracted {
///     println!("result: {text}");
/// } else {
///     println!("no result extracted (stop: {:?})", outcome.run_outcome.stop_reason);
/// }
/// # }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TaskOutcome<C: CustomMsg> {
    /// kernel 의 raw outcome — stop_reason + final transcript.
    pub run_outcome: RunOutcome<C>,
    /// `Extractor::extract(run_outcome.final_messages)` 결과.
    ///
    /// `None` 이면 추출 실패 (e.g., abort 직후 final assistant 메시지 부재, 또는
    /// custom extractor 의 매칭 부재).
    pub extracted: Option<String>,
}

impl<C: CustomMsg> TaskOutcome<C> {
    /// 명시 생성자 — `#[non_exhaustive]` 우회 (외부 crate 의 struct literal 차단
    /// 회피). routing task 만 호출 — 외부 사용 의도 없음.
    #[allow(dead_code)] // commit 5 (routing) 에서 호출처 진입 — 그 전 commit lint 회피.
    pub(crate) fn new(run_outcome: RunOutcome<C>, extracted: Option<String>) -> Self {
        Self {
            run_outcome,
            extracted,
        }
    }
}

// 단위 테스트는 *통합 시나리오* (tests/happy_path.rs) 에 위임.
//
// 사유: kernel `RunOutcome` 가 `#[non_exhaustive]` 라 외부 crate (= fug-loop::task)
// 에서 struct literal *불가능*. TaskOutcome 의 의미 검증은 *RunOutcome 실 생성*
// 이 필요 → Mock LLM 의 e2e flow 를 거친 통합 시나리오로 자연 위임. kernel 에
// `RunOutcome::new` constructor 추가는 *별 chore PR* (본 task scope 외 — 기획 §
// "kernel 변경 0" 정합).
