//! 단위 테스트의 `ToolExecCtx` 보일러플레이트 압축용 owned helper.
//!
//! `ToolExecCtx::new(&cancel, &id)` 는 *borrow* 시그니처라 호출자가 *owned*
//! `CancellationToken` + `ToolCallId` 를 먼저 보유해야 한다. 5+ 단위 테스트가
//! 동일 setup 을 반복 — 본 helper 가 *plain fn* 으로 둘을 묶어 반환.
//!
//! `rstest #[fixture]` 가 아니라 *plain fn* 인 이유: owned tuple 반환은 fixture
//! macro 의 parameter chaining 가치 없음. 기존 `permitted_value()` /
//! `make_validated()` 의 plain fn 패턴과 일관.

use tokio_util::sync::CancellationToken;

use fug_types::ToolCallId;

/// 단위 테스트용 owned (CancellationToken, ToolCallId) 쌍.
///
/// 호출자가 `ToolExecCtx::new(&cancel, &id)` 로 ctx 조립. lifetime borrow 회피.
///
/// # 예시
///
/// ```rust
/// use fug_kernel::{fresh_exec_pair, ToolExecCtx};
///
/// let (cancel, id) = fresh_exec_pair("c1");
/// let ctx = ToolExecCtx::new(&cancel, &id);
/// assert!(!ctx.cancel.is_cancelled());
/// assert_eq!("c1", ctx.tool_call_id.as_ref());
/// ```
pub fn fresh_exec_pair(id: &str) -> (CancellationToken, ToolCallId) {
    (CancellationToken::new(), ToolCallId(id.into()))
}
