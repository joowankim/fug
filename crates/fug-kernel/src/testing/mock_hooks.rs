//! 통합 테스트용 `KernelHooks<NoCustom>` impl 묶음 — `AllowHooks` (정상
//! convert_to_llm) + `StopAfterHooks` (should_stop=true Hard-stop 강제) +
//! `BlockBeforeToolHooks` (before_tool Block 회귀) + `HangingHooks` (hook
//! deadline timeout 회귀).
//!
//! `NoopHooks` (stage_harness.rs) 가 *최소 noop* 인 반면 본 모듈의 hooks 는
//! *통합 시나리오 의도* (LLM 호출 정상 / Hard-stop / Block / timeout 회귀) 를 표현.

use std::time::Duration;

use async_trait::async_trait;
use fug_types::{AgentMessage, BlockReason, Committed, LlmMessage, NoCustom};

use crate::hooks::{HookCtx, KernelHooks, ToolCallView};

/// `convert_to_llm` 이 transcript 길이만큼 stub `User` 메시지 반환 —
/// LLM 호출이 *정상 진행* 되어야 하는 통합 시나리오의 기본 hooks.
pub struct AllowHooks;

#[async_trait]
impl KernelHooks<NoCustom> for AllowHooks {
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<NoCustom>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        msgs.iter()
            .map(|_| LlmMessage::User {
                content: "u".into(),
            })
            .collect()
    }
}

/// `should_stop` 가 *항상 true* — B8 Hard-stop (`Stop::StopAfterTurn`) 회귀용.
/// `convert_to_llm` 은 `AllowHooks` 와 동일 stub 반환 (LLM 진입 자체는 정상).
pub struct StopAfterHooks;

#[async_trait]
impl KernelHooks<NoCustom> for StopAfterHooks {
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<NoCustom>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        msgs.iter()
            .map(|_| LlmMessage::User {
                content: "u".into(),
            })
            .collect()
    }

    async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
        true
    }
}

/// `before_tool` 가 *항상 `Some(BlockReason::UserDenied)`* 반환 — C3 Block
/// 분기 회귀용. tool 실행 단락 → `ToolError::Blocked` → `ToolResult { is_error:
/// true }` commit. run 자체는 *계속* (Block 은 turn 종료 아님).
pub struct BlockBeforeToolHooks;

#[async_trait]
impl KernelHooks<NoCustom> for BlockBeforeToolHooks {
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<NoCustom>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        msgs.iter()
            .map(|_| LlmMessage::User {
                content: "u".into(),
            })
            .collect()
    }

    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        Some(BlockReason::UserDenied)
    }
}

/// `before_tool` 이 *영원히 sleep* — `hook_deadline` 초과 시뮬용. `tokio::test
/// (start_paused = true)` + `tokio::time::advance(deadline + 1ms)` 패턴으로
/// deadline 발동 시 *default decision (None = 허용)* 적용을 회귀. wall-clock
/// 소비 없음.
pub struct HangingHooks;

#[async_trait]
impl KernelHooks<NoCustom> for HangingHooks {
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<NoCustom>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        msgs.iter()
            .map(|_| LlmMessage::User {
                content: "u".into(),
            })
            .collect()
    }

    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        // 1 년 sleep — start_paused + advance 로 deadline 초과 시뮬.
        tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
        unreachable!("HangingHooks::before_tool must be cut off by hook_deadline")
    }
}
