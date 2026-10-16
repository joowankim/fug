//! sub-agent tool 의 *LLM wire* 데이터 타입 + `Stop` → snake_case 매핑.
//!
//! 본 모듈의 타입은 모두 *LLM 으로 직렬화* 되는 경계 — `serde::{Serialize,
//! Deserialize}` derive + field 추가는 *비파괴 진화* (LLM downstream prompt
//! engineering 회귀 회피).

use fug_types::Stop;

/// sub-agent 호출 시 LLM 이 emit 하는 args.
///
/// `prompt` 한 field 만 — sub-agent template (system_prompt / LLM client / tool
/// 등록) 은 [`crate::SubAgentFactory`] 의 책임 (호출자 시점이 아닌 *factory 시점*
/// 에 고정). 동적 override (e.g., `system_prompt_override`) 의 *실 use case*
/// 발견 시점에 *비파괴 field 추가*.
///
/// # 예시
///
/// ```
/// use fug_tools::subagent::SubAgentArgs;
///
/// let raw = r#"{"prompt": "summarize this file"}"#;
/// let args: SubAgentArgs = serde_json::from_str(raw).unwrap();
/// assert_eq!("summarize this file", args.prompt);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct SubAgentArgs {
    /// sub-agent 의 초기 user message 로 들어갈 텍스트.
    pub prompt: String,
}

impl SubAgentArgs {
    /// 1 필수 field constructor.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
        }
    }
}

/// sub-agent 1 run 의 결과 — `Tool::Details` 자리.
///
/// 3 field 모두 *LLM wire-stable* — 새 field 추가는 *비파괴* 이나 *기존 field
/// rename / 타입 변경* 은 *prompt engineering 회귀 위험* 이라 회피.
///
/// # 예시
///
/// ```
/// use fug_tools::subagent::SubAgentResult;
///
/// let result = SubAgentResult::new(Some("done".into()), "no_tool_calls", false);
/// let json = serde_json::to_string(&result).unwrap();
/// assert!(json.contains("\"answer\":\"done\""));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct SubAgentResult {
    /// sub-agent 의 [`fug_loop::task::TaskOutcome::extracted`] 직접 반영.
    ///
    /// `None` = sub-agent 가 *answer 추출 실패* (e.g., abort 직후 final assistant
    /// message 부재, custom extractor 의 매칭 부재).
    pub answer: Option<String>,
    /// [`fug_types::Stop`] variant 의 *snake_case stable wire string*.
    ///
    /// 매핑은 본 모듈의 crate-private `stop_reason_kind` 가 담당 — 8 variant
    /// 명시 매핑 + wildcard `"unknown"` fallback. `Stop` 이 `#[non_exhaustive]`
    /// 라 외부 crate 의 exhaustive match 컴파일 강제 불가 → 본 crate 의 8-variant
    /// 회귀 테스트가 *현 vocab 회귀 자리*.
    pub stop_reason: String,
    /// [`fug_types::Stop::is_hard`] mirror — LLM 의 *retry 판단 1차 신호*.
    ///
    /// `true` = hard stop (abort / error / StopAfterTurn / InvalidResume /
    /// ResumeIdle) — answer 신뢰 낮음. `false` = soft stop (NoToolCalls /
    /// AllToolsTerminate) — 정상 종료, answer 신뢰 OK.
    pub is_hard_stop: bool,
}

impl SubAgentResult {
    /// 3 필수 field constructor.
    pub fn new(
        answer: Option<String>,
        stop_reason: impl Into<String>,
        is_hard_stop: bool,
    ) -> Self {
        Self {
            answer,
            stop_reason: stop_reason.into(),
            is_hard_stop,
        }
    }
}

/// `Stop` variant → snake_case stable wire string.
///
/// 매핑 vocab 은 [`fug_types::BlockReason::as_kind`] / [`fug_types::ToolError::
/// as_kind`] 의 *snake_case convention* 정합 (fug 전체 wire 안정성 어휘 공통).
///
/// # `#[non_exhaustive]` 정책
///
/// `Stop` 은 `#[non_exhaustive]` 라 *외부 crate (= fug-tools) 에서는
/// exhaustive match 컴파일 강제 불가* — wildcard `_` 가 필수. 새 variant 가
/// fug-types 에 추가되면 *말없이* `"unknown"` fallback 으로 떨어짐 (LLM 측이
/// "*아는 종료 사유 외*" 를 *명확히 인지* 가능한 wire 마커).
///
/// **회귀 책임**: 본 crate 의 `stop_reason_kind_maps_every_variant_to_snake_case`
/// 테스트가 *현 8 variant 매핑 모두 명시* — fug-types 의 Stop variant 추가 시
/// *수동 갱신* (테스트가 새 variant 를 도달 안 함 + wire 가 `"unknown"` 반환
/// 회귀로 catch 권장 — 실 발견은 *fug 전체 release prep* 자리).
pub(crate) fn stop_reason_kind(stop: &Stop) -> &'static str {
    match stop {
        Stop::StopAfterTurn => "stop_after_turn",
        Stop::StreamError { .. } => "stream_error",
        Stop::StreamAborted => "stream_aborted",
        Stop::ExternalAbort => "external_abort",
        Stop::InvalidResume => "invalid_resume",
        Stop::ResumeIdle => "resume_idle",
        Stop::NoToolCalls => "no_tool_calls",
        Stop::AllToolsTerminate => "all_tools_terminate",
        // fug-types 의 *non_exhaustive 진화* fallback — 새 variant 가 추가되면
        // 본 자리는 `"unknown"` 반환 + 본 crate 회귀 테스트는 *새 case 추가* 가
        // 수동 갱신 자리. wildcard `_` 가 컴파일 통과 강제 — fug-types non_exhaustive
        // 정책 정합.
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::stop_after_turn(Stop::StopAfterTurn, "stop_after_turn")]
    #[case::stream_error(Stop::StreamError { msg: "x".into() }, "stream_error")]
    #[case::stream_aborted(Stop::StreamAborted, "stream_aborted")]
    #[case::external_abort(Stop::ExternalAbort, "external_abort")]
    #[case::invalid_resume(Stop::InvalidResume, "invalid_resume")]
    #[case::resume_idle(Stop::ResumeIdle, "resume_idle")]
    #[case::no_tool_calls(Stop::NoToolCalls, "no_tool_calls")]
    #[case::all_tools_terminate(Stop::AllToolsTerminate, "all_tools_terminate")]
    fn stop_reason_kind_maps_every_variant_to_snake_case(
        #[case] stop: Stop,
        #[case] expected: &'static str,
    ) {
        // act
        let actual = stop_reason_kind(&stop);

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn sub_agent_args_round_trips_via_serde_json() {
        // arrange
        let expected = SubAgentArgs::new("go");

        // act
        let json = serde_json::to_string(&expected).expect("Serialize OK");
        let actual: SubAgentArgs = serde_json::from_str(&json).expect("Deserialize OK");

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn sub_agent_result_round_trips_via_serde_json() {
        // arrange — abort 경로 representative.
        let expected = SubAgentResult::new(None, "external_abort", true);

        // act
        let json = serde_json::to_string(&expected).expect("Serialize OK");
        let actual: SubAgentResult = serde_json::from_str(&json).expect("Deserialize OK");

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn sub_agent_result_serializes_answer_some_as_string() {
        // arrange — LLM wire 형태 회귀: Some(text) 가 JSON string 으로 *flatten*
        // (`{"answer": "..."}` 형태 — `{"answer": {"Some": "..."}}` 아님).
        let result = SubAgentResult::new(Some("hello".into()), "no_tool_calls", false);

        // act
        let json = serde_json::to_string(&result).expect("Serialize OK");

        // assert
        assert!(
            json.contains("\"answer\":\"hello\""),
            "answer Some 가 string 으로 flatten 되어야 함. got: {json}"
        );
        assert!(
            json.contains("\"is_hard_stop\":false"),
            "is_hard_stop field 가 boolean 으로 직렬화되어야 함. got: {json}"
        );
    }

    #[rstest]
    fn sub_agent_result_serializes_answer_none_as_null() {
        // arrange — LLM wire 형태 회귀: None 이 JSON null 로 표현 (parent LLM 이
        // "answer 부재" 를 명확히 인지 가능).
        let result = SubAgentResult::new(None, "external_abort", true);

        // act
        let json = serde_json::to_string(&result).expect("Serialize OK");

        // assert
        assert!(
            json.contains("\"answer\":null"),
            "answer None 이 JSON null 로 직렬화되어야 함. got: {json}"
        );
    }
}
