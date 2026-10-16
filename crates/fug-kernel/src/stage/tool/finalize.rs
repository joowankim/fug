//! C6 Tool-Stage — 트랙 합류점.
//!
//! design ref: `docs/concept/04-stages.md § C6 finalize`.
//!
//! `finalize` 자유 fn — success track (`MaybeOverriddenResult`) + error track
//! (`ToolError`) 둘 다 받아 단일 `ToolResult<Value>` 로 합류. *Stop 발사 0*
//! (I6 errors-as-data — 모든 실패는 `is_error: true` 로 데이터화).

use fug_types::{ToolCallId, ToolError, ToolResult};
use serde_json::{json, Value};

use crate::stage::tool::MaybeOverriddenResult;

/// success/error 두 트랙을 합류해 최종 `ToolResult` 생성.
///
/// success track → C5 의 override 가 반영된 `is_error` (true/false).
/// error track → `is_error: true` + 구조화된 `details` (ToolError variant 별).
///
/// # Required practices
///
/// - *Stop 절대 안 함* — 모든 실패는 `ToolResult { is_error: true }` 로 데이터화.
/// - `ToolError` 가 `#[non_exhaustive]` 라 새 variant 미래 추가 대비 `_` arm
///   포함 — 비파괴성 우선 (디자인 결정 7).
pub(super) fn finalize(
    call_id: ToolCallId,
    track: Result<MaybeOverriddenResult, ToolError>,
) -> ToolResult<Value> {
    match track {
        Ok(maybe) => ToolResult {
            call_id,
            details: maybe.details,
            is_error: maybe.is_error,
        },
        Err(err) => ToolResult {
            call_id,
            details: tool_error_to_value(&err),
            is_error: true,
        },
    }
}

/// `ToolError` 의 variant 별 LLM-serializable JSON 형태.
///
/// `error` tag 는 `ToolError::as_kind` — fug-types 가 single source-of-truth 로
/// wire-stable snake_case 를 보장. `Blocked.reason` 도 `BlockReason::as_kind`
/// 로 동일 보장 (Debug 의존 제거).
///
/// `#[non_exhaustive]` 비파괴성 위해 `_` arm 포함 — fug-kernel 미갱신 상태로
/// fug-types 가 새 variant 를 추가해도 fallback 이 `as_kind` 의 새 kind 를
/// 그대로 노출 (details 필드는 후속 patch 가 채움) — `"unknown"` 하드코딩으로
/// 정보 손실하지 않음 (디자인 결정 7).
fn tool_error_to_value(err: &ToolError) -> Value {
    let kind = err.as_kind();
    match err {
        ToolError::NotFound { name } => json!({"error": kind, "name": name}),
        ToolError::InvalidArgs { msg } => json!({"error": kind, "msg": msg}),
        ToolError::Blocked { reason } => json!({"error": kind, "reason": reason.as_kind()}),
        ToolError::Execution { msg } => json!({"error": kind, "msg": msg}),
        ToolError::Timeout => json!({"error": kind}),
        ToolError::Cancelled => json!({"error": kind}),
        _ => json!({"error": kind}),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use fug_types::BlockReason;

    use super::*;

    #[rstest]
    fn finalize_success_track_yields_is_error_false() {
        // arrange
        let call_id = ToolCallId("c1".into());
        let maybe = MaybeOverriddenResult {
            details: json!({"k": "v"}),
            is_error: false,
        };

        // act
        let result = finalize(call_id.clone(), Ok(maybe));

        // assert
        assert_eq!(call_id, result.call_id);
        assert_eq!(json!({"k": "v"}), result.details);
        assert!(!result.is_error);
    }

    #[rstest]
    fn finalize_success_track_preserves_is_error_when_override_set_true() {
        // arrange — hook override 가 is_error=true 결정. C6 는 그대로 통과.
        let call_id = ToolCallId("c1".into());
        let maybe = MaybeOverriddenResult {
            details: json!({"redacted": true}),
            is_error: true,
        };

        // act
        let result = finalize(call_id, Ok(maybe));

        // assert
        assert!(result.is_error);
    }

    #[rstest]
    #[case::not_found(
        ToolError::NotFound { name: "x".into() },
        json!({"error": "not_found", "name": "x"})
    )]
    #[case::invalid_args(
        ToolError::InvalidArgs { msg: "bad".into() },
        json!({"error": "invalid_args", "msg": "bad"})
    )]
    #[case::blocked(
        ToolError::Blocked { reason: BlockReason::UserDenied },
        json!({"error": "blocked", "reason": "user_denied"})
    )]
    #[case::execution(
        ToolError::Execution { msg: "boom".into() },
        json!({"error": "execution", "msg": "boom"})
    )]
    #[case::timeout(ToolError::Timeout, json!({"error": "timeout"}))]
    #[case::cancelled(ToolError::Cancelled, json!({"error": "cancelled"}))]
    fn finalize_each_tool_error_variant_yields_structured_error_value(
        #[case] err: ToolError,
        #[case] expected_details: Value,
    ) {
        // arrange
        let call_id = ToolCallId("c1".into());

        // act
        let result = finalize(call_id, Err(err));

        // assert — 모든 ToolError variant 가 is_error=true + 구조화 details.
        assert!(result.is_error);
        assert_eq!(expected_details, result.details);
    }
}
