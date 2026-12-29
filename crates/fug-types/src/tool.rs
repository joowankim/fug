//! Tool 실행 결과 데이터 + 에러 분류 + 메타데이터.
//!
//! Tool *trait* 자체는 `fug-kernel` 책임 — fug-types 에는 데이터만.

use crate::ids::ToolCallId;

/// Tool 실행 결과 — `D` 는 tool-specific 출력 타입.
///
/// kernel boundary 에서는 보통 `ToolResult<serde_json::Value>` 또는 erased
/// form 으로 다룬다.
///
/// `is_error` 는 *도메인 에러 플래그* — 도구가 잡아 LLM 에 알리는 실패.
/// 시스템 에러 (실행 자체 불가) 는 별도 `ToolError` 로 분리.
///
/// # 예시
///
/// ```
/// use fug_types::{ToolResult, ToolCallId};
///
/// let result = ToolResult {
///     call_id: ToolCallId("c_1".into()),
///     details: "ok".to_string(),
///     is_error: false,
/// };
/// assert!(!result.is_error);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ToolResult<D> {
    pub call_id: ToolCallId,
    pub details: D,
    /// 도메인 에러 플래그. 시스템 에러는 `ToolError` 로.
    pub is_error: bool,
}

/// `after_tool` hook 이 결과를 override 할 때 반환.
///
/// `details` 는 raw JSON string — hook 은 *어떤 tool* 의 결과든 동일한 모양으로
/// override 한다 (type erased).
///
/// # 예시
///
/// ```
/// use fug_types::ToolResultOverride;
///
/// let override_ = ToolResultOverride {
///     details: r#""redacted""#.into(),
///     is_error: false,
/// };
/// assert!(!override_.is_error);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResultOverride {
    pub details: String,
    pub is_error: bool,
}

/// Tool 등록 시점 메타데이터 — driver 가 LLM 에 노출할 schema.
///
/// `input_schema` 는 raw JSON Schema string — fug-types 는 schema 검증을
/// 하지 않으므로 string 그대로 보관.
///
/// # 예시
///
/// ```
/// use fug_types::ToolSchema;
///
/// let schema = ToolSchema {
///     name: "search".into(),
///     description: "Web search".into(),
///     input_schema: r#"{"type":"object"}"#.into(),
/// };
/// assert_eq!("search", schema.name);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub input_schema: String,
}

/// Tool 의 cancel 안전성 분류 — driver 의 register 정책이 검증한다.
///
/// - `Safe`: 어디서 끊겨도 부수효과 0.
/// - `Unsafe`: cancel 신호 honor 안 함.
/// - `RequiresCleanup`: cancel 시 grace period 안에 cleanup.
///
/// driver 별 정책: chat 은 `Safe` 만 허용, task 는 모두 허용.
///
/// # 예시
///
/// ```
/// use fug_types::CancelSafety;
///
/// assert_ne!(CancelSafety::Safe, CancelSafety::Unsafe);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CancelSafety {
    Safe,
    Unsafe,
    RequiresCleanup,
}

/// 권한 검사가 호출을 막은 이유 — driver 정책 enum.
///
/// `#[non_exhaustive]` — driver 가 자기 정책에 맞는 variant 를 후속 추가.
///
/// # 예시
///
/// ```
/// use fug_types::BlockReason;
///
/// let reason = BlockReason::UserDenied;
/// assert!(matches!(reason, BlockReason::UserDenied));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockReason {
    UserDenied,
    PolicyViolation,
    /// 권한 확인이 제한 시간 안에 끝나지 않음. 허락받지 못한 호출이므로 막는다.
    PermissionTimeout,
}

impl BlockReason {
    /// LLM 으로 노출되는 *안정 직렬화 kind* — `Debug` 와 분리된 wire-stable
    /// snake_case 문자열.
    ///
    /// `Debug` 출력은 *programmer-facing* 이라 variant rename / 필드 추가 시
    /// 말없이 변형 → LLM downstream prompt engineering 회귀 위험. `as_kind`
    /// 는 그 경계를 데이터화 (ground-truth § 6 errors-as-data).
    ///
    /// match 는 fug-types 내부에서 *exhaustive* — 새 variant 추가 시 컴파일러가
    /// `as_kind` 갱신을 강제한다 (외부 crate 의 `#[non_exhaustive]` 비파괴성과
    /// 별개).
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::BlockReason;
    ///
    /// assert_eq!("user_denied", BlockReason::UserDenied.as_kind());
    /// assert_eq!("policy_violation", BlockReason::PolicyViolation.as_kind());
    /// assert_eq!("permission_timeout", BlockReason::PermissionTimeout.as_kind());
    /// ```
    pub fn as_kind(&self) -> &'static str {
        match self {
            BlockReason::UserDenied => "user_denied",
            BlockReason::PolicyViolation => "policy_violation",
            BlockReason::PermissionTimeout => "permission_timeout",
        }
    }
}

/// Tool 실행 중 발생한 *시스템 에러*.
///
/// 도메인 에러 (도구 로직이 잡아 보낸 fail return) 와 구분 — 도메인 에러는
/// `ToolResult { is_error: true, .. }` 로 표현한다.
///
/// `#[non_exhaustive]` — 새 시스템 에러 분류 추가에 비파괴.
///
/// # 예시
///
/// ```
/// use fug_types::{ToolError, BlockReason};
///
/// let err = ToolError::Blocked { reason: BlockReason::UserDenied };
/// assert!(matches!(err, ToolError::Blocked { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolError {
    /// 실행 중 panic 또는 unrecoverable error.
    Execution { msg: String },
    /// 실행 시간 초과.
    Timeout,
    /// cancel 신호로 중단됨.
    Cancelled,
    /// 권한 검사가 차단함.
    Blocked { reason: BlockReason },
    /// schema 검증 실패.
    InvalidArgs { msg: String },
    /// 등록되지 않은 tool 이름.
    NotFound { name: String },
}

impl ToolError {
    /// `Execution { msg }` variant 의 *constructor helper* — `.map_err(|e|
    /// ToolError::Execution { msg: format!("...") })` 자리 *호출자 dedup*.
    ///
    /// adapter / Tool impl 자리에서 외부 system error (process spawn / FS I/O /
    /// HTTP 등) 를 `Execution` variant 로 wrap 자리 패턴 9+ 자리 — `ToolError::
    /// execution(format!("..."))` 자리 자연.
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::ToolError;
    ///
    /// let err = ToolError::execution("bash spawn failed: ENOENT");
    /// assert!(matches!(err, ToolError::Execution { .. }));
    /// assert_eq!("execution", err.as_kind());
    /// ```
    pub fn execution(msg: impl Into<String>) -> Self {
        ToolError::Execution { msg: msg.into() }
    }

    /// LLM 으로 노출되는 *안정 직렬화 kind* — `Debug` 와 분리된 wire-stable
    /// snake_case 문자열.
    ///
    /// match 는 fug-types 내부에서 *exhaustive* — 새 variant 추가 시 컴파일러가
    /// `as_kind` 갱신을 강제한다 (외부 crate 의 `#[non_exhaustive]` 비파괴성과
    /// 별개로 wire 안정성 단일 source-of-truth 확보).
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::{BlockReason, ToolError};
    ///
    /// assert_eq!("not_found", ToolError::NotFound { name: "x".into() }.as_kind());
    /// assert_eq!(
    ///     "blocked",
    ///     ToolError::Blocked { reason: BlockReason::UserDenied }.as_kind(),
    /// );
    /// ```
    pub fn as_kind(&self) -> &'static str {
        match self {
            ToolError::Execution { .. } => "execution",
            ToolError::Timeout => "timeout",
            ToolError::Cancelled => "cancelled",
            ToolError::Blocked { .. } => "blocked",
            ToolError::InvalidArgs { .. } => "invalid_args",
            ToolError::NotFound { .. } => "not_found",
        }
    }
}

/// Tool 실행의 *외부 표면 결과* — `AgentEvent::ToolEnd` 의 `outcome` 자리 (FUG-91).
///
/// kernel `C6 finalize` 가 errors-as-data 화한 `ToolResult { is_error, details }` 의
/// *외부 listener* (loop / Application) 자리 단순화된 enum. `Ok` / `Err { summary }`
/// 의 *exhaustive 2 variant* — listener 가 *정상 vs 실패* 자리 컴파일 타임 분기
/// 강제 (`is_error: bool` + `summary: Option<String>` 의 redundant invariant 제거).
///
/// `summary` 는 *raw error payload* — kernel `tool_error_to_value` 의 JSON
/// (`{"error": kind, "msg"|"name"|"reason": ...}`) 또는 도메인 에러의 tool-specific
/// JSON 의 `details.to_string()`. *user-facing 한글 텍스트* 자리 변환은 Application
/// 책임 (glossary `application` entry 의 *error UX formatting*).
///
/// `#[non_exhaustive]` — 새 variant (e.g. `Pending`, `Partial`) 미래 자리 비파괴.
///
/// # 예시
///
/// ```
/// use fug_types::ToolOutcome;
///
/// let ok = ToolOutcome::Ok;
/// assert!(!ok.is_err());
///
/// let err = ToolOutcome::Err {
///     summary: r#"{"error":"timeout"}"#.into(),
/// };
/// assert!(err.is_err());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolOutcome {
    /// 정상 종료 — `ToolResult { is_error: false }` 또는 hook override 자리
    /// `is_error: false`.
    Ok,
    /// 실패 종료 — `ToolResult { is_error: true, details: <JSON> }` 의
    /// `details.to_string()` 자리 raw payload 보존.
    Err {
        /// raw error payload (JSON string). `tool_error_to_value` 의 결과 또는
        /// 도메인 에러 자리 tool-specific JSON.
        summary: String,
    },
}

impl ToolOutcome {
    /// `Err` variant 여부 — UI 색 분기 / driver stderr 분기 자리 호환
    /// (기존 `AgentEvent::ToolEnd.is_error: bool` 의 자연 대체).
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::ToolOutcome;
    ///
    /// assert!(!ToolOutcome::Ok.is_err());
    /// assert!(ToolOutcome::Err { summary: "x".into() }.is_err());
    /// ```
    pub fn is_err(&self) -> bool {
        matches!(self, ToolOutcome::Err { .. })
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;

    #[fixture]
    fn sample_tool_call_id() -> ToolCallId {
        ToolCallId("c_1".into())
    }

    #[fixture]
    fn sample_tool_result_u32(sample_tool_call_id: ToolCallId) -> ToolResult<u32> {
        ToolResult {
            call_id: sample_tool_call_id,
            details: 42,
            is_error: true,
        }
    }

    #[fixture]
    fn sample_tool_schema() -> ToolSchema {
        ToolSchema {
            name: "n".into(),
            description: "d".into(),
            input_schema: "{}".into(),
        }
    }

    #[fixture]
    fn sample_tool_result_override() -> ToolResultOverride {
        ToolResultOverride {
            details: r#""x""#.into(),
            is_error: true,
        }
    }

    #[rstest]
    fn tool_result_full_equality_through_clone(sample_tool_result_u32: ToolResult<u32>) {
        // arrange
        let expected = sample_tool_result_u32.clone();

        // act
        let actual = sample_tool_result_u32;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    #[case::safe_vs_unsafe(CancelSafety::Safe, CancelSafety::Unsafe)]
    #[case::safe_vs_cleanup(CancelSafety::Safe, CancelSafety::RequiresCleanup)]
    #[case::unsafe_vs_cleanup(CancelSafety::Unsafe, CancelSafety::RequiresCleanup)]
    fn cancel_safety_variants_are_distinct(
        #[case] left: CancelSafety,
        #[case] right: CancelSafety,
    ) {
        // act + assert
        assert_ne!(left, right);
    }

    #[rstest]
    fn tool_error_execution_helper_wraps_msg_into_variant() {
        // arrange
        let expected_msg = "bash spawn failed: ENOENT";

        // act
        let actual = ToolError::execution(expected_msg);

        // assert
        assert!(matches!(actual, ToolError::Execution { .. }));
        if let ToolError::Execution { msg } = actual {
            assert_eq!(expected_msg, msg);
        }
    }

    #[rstest]
    fn tool_error_execution_helper_accepts_format_string() {
        // arrange — `impl Into<String>` 자리 호출자 자연 (format! 자리).
        let path = "/tmp/x";
        let err_kind = "permission denied";

        // act
        let actual = ToolError::execution(format!("file open {path} failed: {err_kind}"));

        // assert
        if let ToolError::Execution { msg } = actual {
            assert_eq!("file open /tmp/x failed: permission denied", msg);
        } else {
            panic!("expected Execution variant");
        }
    }

    #[rstest]
    fn tool_error_blocked_full_equality() {
        // arrange
        let expected = ToolError::Blocked {
            reason: BlockReason::PolicyViolation,
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn tool_schema_full_equality(sample_tool_schema: ToolSchema) {
        // arrange
        let expected = sample_tool_schema.clone();

        // act
        let actual = sample_tool_schema;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn tool_result_override_full_equality(sample_tool_result_override: ToolResultOverride) {
        // arrange
        let expected = sample_tool_result_override.clone();

        // act
        let actual = sample_tool_result_override;

        // assert
        assert_eq!(expected, actual);
    }

    // ─── FUG-91: ToolOutcome ─────────────────────────────────────────────

    #[rstest]
    fn tool_outcome_ok_and_err_are_distinct() {
        // FUG-91 Q1 — Ok 와 Err 는 *서로 다른 equality*. ToolOutcome enum 의
        // 두 variant 가 의미적으로 분리됨을 강제.
        // arrange
        let ok = ToolOutcome::Ok;
        let err = ToolOutcome::Err {
            summary: "x".into(),
        };

        // act + assert
        assert_ne!(ok, err);
    }

    #[rstest]
    fn tool_outcome_ok_is_not_err() {
        // FUG-91 Q2 — is_err() 자리 정상 종료 false. UI 색 분기 / driver
        // stderr 분기 의 기존 `is_error: bool` 자리 자연 대체.
        // arrange
        let outcome = ToolOutcome::Ok;

        // act + assert
        assert!(!outcome.is_err());
    }

    #[rstest]
    fn tool_outcome_err_is_err() {
        // FUG-91 Q3 — is_err() 자리 실패 종료 true. summary 의 payload 여부
        // 와 무관하게 *variant 자체* 가 분기 기준.
        // arrange
        let outcome = ToolOutcome::Err {
            summary: r#"{"error":"timeout"}"#.into(),
        };

        // act + assert
        assert!(outcome.is_err());
    }
}
