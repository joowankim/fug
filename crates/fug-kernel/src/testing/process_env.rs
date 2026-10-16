//! 단위 테스트의 `ProcessToolCtx` 보일러플레이트 압축용 owned helper.
//!
//! `process_tool_call` 의 composition 테스트는 *registry / config / cancel /
//! id* 4 가지 owned 값을 setup 한 뒤 `ProcessToolCtx::<NoCustom> { ..borrows.. }`
//! 로 묶는 패턴이 8 회 반복 — 본 helper 가 *plain fn* 으로 4 owned 값을 묶어
//! 반환. `hooks` 는 시나리오마다 다르므로 (`AllowHooks` / `DenyHooks` /
//! `OverrideAfterHooks` 등) helper 가 부담하지 않는다.
//!
//! `fresh_exec_pair` (testing/exec_ctx.rs) 와 동일한 *plain fn + owned tuple*
//! 패턴 — `permitted_value()` / `make_validated()` / `seed_request()` 의 기존
//! 패턴 일관.

use std::sync::Arc;

use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use fug_types::ToolCallId;

use crate::config::KernelConfig;
use crate::tool::ToolRegistry;
use crate::usage::TokenUsageState;

/// 단위 테스트용 owned (ToolRegistry, KernelConfig, CancellationToken,
/// ToolCallId) 4-튜플.
///
/// 호출자가 등록할 도구는 `registry.register(...)` 로 추가, `hooks` 는 시나리오별
/// 따로 정의, `ProcessToolCtx { .. }` 는 borrow 4 개로 조립.
///
/// # 예시
///
/// ```rust
/// use fug_kernel::{fresh_process_env, EchoTool};
///
/// let (mut registry, _config, cancel, id) = fresh_process_env();
/// registry.register(EchoTool);
/// assert!(!cancel.is_cancelled());
/// assert_eq!("c1", id.as_ref());
/// ```
pub fn fresh_process_env() -> (ToolRegistry, KernelConfig, CancellationToken, ToolCallId) {
    (
        ToolRegistry::new(),
        KernelConfig::new(),
        CancellationToken::new(),
        ToolCallId("c1".into()),
    )
}

/// FUG-66 — test에서 `ProcessToolCtx`나 `StageCtx` 조립 시 빈 `TokenUsageState`를 보유한
/// 공유 Arc를 만든다. 실제 record는 test가 직접 `usage.write().await.record(...)`로 진입.
#[must_use]
pub fn fresh_usage_arc() -> Arc<RwLock<TokenUsageState>> {
    Arc::new(RwLock::new(TokenUsageState::default()))
}
