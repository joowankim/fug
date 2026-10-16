//! 종료 enum (I7). 평탄 8-variant + `is_hard()` exhaustive classification.

/// Run 루프의 모든 종료 경로 (I7).
///
/// 8개 variant — 새 종료 경로는 *반드시 variant 추가* 로 표현되며,
/// `is_hard()` 의 exhaustive match 가 컴파일 타임에 분류를 강제한다.
///
/// **Hard / Soft** 의미:
/// - Hard (`is_hard() == true`): 즉시 finalize. follow-up/steering 큐 무시.
/// - Soft (`is_hard() == false`): A3 가 follow-up 큐 확인 후 결정.
///
/// `#[non_exhaustive]` 로 후속 variant 추가가 외부 crate 에 비파괴.
///
/// # 예시
///
/// ```
/// use fug_types::Stop;
///
/// assert!(Stop::StopAfterTurn.is_hard());
/// assert!(!Stop::NoToolCalls.is_hard());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stop {
    /// `should_stop_after_turn` hook 이 true 반환 (B8). Hard.
    StopAfterTurn,
    /// LLM stream 에서 에러 발생 (B3). Hard.
    StreamError { msg: String },
    /// LLM stream 의 abort 신호 (B3). Hard.
    StreamAborted,
    /// 외부 abort 신호. Hard.
    ExternalAbort,
    /// Resume 시 last message 가 부적합 — 빈 transcript 또는 손상된 jsonl
    /// 등 *진짜 invalid* 자리 (A1). Hard. 사용자 입력 실수 / 디스크 손상의
    /// 신호라 Error 알림이 합리적.
    InvalidResume,
    /// Resume 시 transcript 마지막이 Assistant — *대화 자연 종료 후 재개*
    /// (A1). Hard. 자동 turn 진입은 불가하지만 *정상 시나리오* 라 알림
    /// 부재 (silent). 사용자 새 입력 시 새 run 시작 자연 흐름.
    ResumeIdle,
    /// Assistant 가 tool call 없이 종료 (B4). Soft.
    NoToolCalls,
    /// Batch 의 모든 tool 이 `terminate=true` 합의 (B6). Soft.
    AllToolsTerminate,
}

impl Stop {
    /// Hard variant 이면 `true`, Soft 이면 `false`.
    ///
    /// **Required practice**: exhaustive match (wildcard `_` 금지). 새 variant
    /// 추가 시 컴파일러가 case 추가를 강제 — I7 진화 안전 보장.
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::Stop;
    ///
    /// assert!(Stop::ExternalAbort.is_hard());
    /// assert!(Stop::StreamError { msg: "boom".into() }.is_hard());
    /// assert!(!Stop::AllToolsTerminate.is_hard());
    /// ```
    pub fn is_hard(&self) -> bool {
        match self {
            Self::StopAfterTurn
            | Self::StreamError { .. }
            | Self::StreamAborted
            | Self::ExternalAbort
            | Self::InvalidResume
            | Self::ResumeIdle => true,
            Self::NoToolCalls | Self::AllToolsTerminate => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::stop_after_turn(Stop::StopAfterTurn, true)]
    #[case::stream_error(Stop::StreamError { msg: "x".into() }, true)]
    #[case::stream_aborted(Stop::StreamAborted, true)]
    #[case::external_abort(Stop::ExternalAbort, true)]
    #[case::invalid_resume(Stop::InvalidResume, true)]
    #[case::resume_idle(Stop::ResumeIdle, true)]
    #[case::no_tool_calls(Stop::NoToolCalls, false)]
    #[case::all_tools_terminate(Stop::AllToolsTerminate, false)]
    fn is_hard_classifies_each_variant(#[case] stop: Stop, #[case] expected: bool) {
        // act
        let actual = stop.is_hard();

        // assert
        assert_eq!(expected, actual);
    }
}
