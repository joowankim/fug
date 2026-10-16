//! B2 Turn-Stage — transform_context + convert_to_llm → LlmRequest. I8 단일 진입점.
//!
//! design ref: `docs/concept/04-stages.md § B2`.
//!
//! # Required practices
//!
//! - I8 (LLM boundary): 본 stage 가 `LlmRequest::new` 호출하는 *유일* 자리.
//!   다른 stage 는 `state.pending_llm_request` *읽기만* (B3 가 take 로 소비).
//! - hook timeout → default decision (transform_context 는 *passthrough
//!   transcript snapshot*, convert_to_llm 은 *빈 LlmMessage Vec*). stage 자체는
//!   자연 종료 — turn 진행은 정상 (defensive-design 추가 8).
//! - cancel 발동 → `Stop::ExternalAbort` yield (hook 호출 *전후* polling).
//! - cross-yield borrow 회피: state.transcript 는 *진입 시 1 회 clone* snapshot,
//!   stream! 안에서는 owned local 만 사용. 마지막에 `state.pending_llm_request =
//!   Some(req)` 1 회 mut write (yield 없음).
//!
//! # model / max_tokens 필드 source (FUG-46)
//!
//! `LlmRequest.model` = `ctx.config.model.clone().unwrap_or_default()` — `None`
//! 시 빈 string (legacy 동작). driver / Application 이 *명시* 책임 (ground-truth
//! § 1 — kernel 은 driver 가 명시한 model 을 받기만).
//!
//! `LlmRequest.max_tokens` = `ctx.config.max_tokens` 직접 — `None` 시 wire 부재
//! (provider 측 default 또는 거부 — Anthropic Messages API 가 required).
//!
//! # tools / thinking 필드 source (FUG-83)
//!
//! `LlmRequest.tools` = `ctx.tools.schemas()` — 등록 0 건 시 빈 vec (wire 의
//! `tools` 필드 부재, legacy 동등). driver 가 `ToolRegistry::register` 자리에
//! 명시한 도구가 *그대로* B2 합성에 도달. 본 라인 부재로 (FUG-82 진단 자리)
//! 모든 provider 의 tool 호출이 영구 차단됐던 결함을 fix.
//!
//! `LlmRequest.thinking` = `ctx.config.thinking` 직접 — `Off` (default) 시
//! provider 측 wire 부재 매핑 (Anthropic / Gemini 양쪽 정합 — FUG-82 의 Gemini
//! `Off → wire 부재` 결정과 동일). `Standard` / `Extended { budget_tokens }` 시
//! provider adapter (`convert_to_llm`) 가 wire 합성.
//!
//! 외부 진입 패턴 (chat-cli / task-cli 등 Application):
//! ```ignore
//! let mut cfg = KernelConfig::new();
//! cfg.model = Some("claude-opus-4-7".into());
//! cfg.max_tokens = Some(4096);
//! cfg.thinking = ThinkingLevel::Extended { budget_tokens: 4096 };
//! IdleChatBuilder.config(cfg)  // 또는 IdleTaskBuilder
//! ```

use async_stream::stream;
use fug_types::{CustomMsg, LlmRequest, Stop};
use futures::stream::BoxStream;
use tokio::time::timeout;

use crate::hooks::HookCtx;
use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

/// `hooks.transform_context` (hook_deadline) → `hooks.convert_to_llm` (hook_deadline)
/// → `LlmRequest` 생성 후 `state.pending_llm_request = Some(req)`.
///
/// 각 hook 의 timeout 시:
/// - `transform_context` → fallback = 원본 transcript snapshot 그대로.
/// - `convert_to_llm` → fallback = 빈 `Vec<LlmMessage>` (provider 가 거부할 수
///   있지만 *stage 자체 hang 회피* 가 우선 — defensive-design 추가 8).
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::prepare_llm_context};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     prepare_llm_context(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn prepare_llm_context<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // 진입 시 1 회 snapshot — stream! 안 owned 사용 (state borrow 0).
    let transcript = state.transcript.clone();
    Box::pin(stream! {
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        let hook_ctx = HookCtx::new(ctx.cancel).with_usage(ctx.usage);

        // transform_context: timeout 시 원본 snapshot 그대로 move 재사용 (clone 없음).
        let transformed = match timeout(
            ctx.config.hook_deadline,
            ctx.hooks.transform_context(&transcript, &hook_ctx),
        )
        .await
        {
            Ok(t) => t,
            Err(_) => transcript,
        };

        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }

        // convert_to_llm: timeout 시 빈 Vec fallback (Default = empty).
        let llm_messages = timeout(
            ctx.config.hook_deadline,
            ctx.hooks.convert_to_llm(&transformed, &hook_ctx),
        )
        .await
        .unwrap_or_default();

        // I8 enforcement — 본 stage 가 LlmRequest::new 호출하는 유일 자리.
        // model / max_tokens 는 KernelConfig 의 명시 값 채움 (FUG-46) — None 시
        // legacy 동등 (model = "", max_tokens 부재). tools / thinking 은
        // 각각 ToolRegistry 와 KernelConfig 의 명시 값 채움 (FUG-83) — 빈 vec /
        // Off 시 provider 측 wire 부재.
        let mut req = LlmRequest::new(ctx.config.model.clone().unwrap_or_default());
        req.messages = llm_messages;
        req.max_tokens = ctx.config.max_tokens;
        req.tools = ctx.tools.schemas();
        req.thinking = ctx.config.thinking;
        state.pending_llm_request = Some(req);
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom, Partial, ThinkingLevel};

    use crate::hooks::KernelHooks;
    use crate::stage::drive_stage;
    use crate::testing::{EchoTool, StageHarness};

    use super::*;

    /// 정상 hooks — convert_to_llm 이 transcript 길이만큼 User stub 반환.
    struct AllowHooks;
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

    /// transform_context 가 *무한 sleep* — hook_deadline timeout 시뮬 (start_paused).
    struct SlowTransformHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for SlowTransformHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn transform_context(
            &self,
            transcript: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<Committed<AgentMessage<NoCustom>>> {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            transcript.to_vec()
        }
    }

    #[tokio::test]
    async fn prepare_llm_context_normal_hooks_sets_pending_llm_request() {
        // ζ-5b: 정상 hooks 경로 — transform_context (default passthrough) +
        // convert_to_llm → LlmRequest 생성 + state.pending_llm_request set.
        // arrange — transcript 1 메시지.
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + pending_llm_request set + messages 1 (AllowHooks 가
        // transcript 길이만큼 stub User 반환).
        assert!(matches!(result, Ok(())));
        let req = state.pending_llm_request.as_ref().expect("LlmRequest set");
        assert_eq!(1, req.messages.len());
        // KernelConfig.model = None default → 빈 string (legacy 동등, FUG-46).
        assert_eq!("", req.model);
        // KernelConfig.max_tokens = None default → wire 부재 (FUG-46).
        assert_eq!(None, req.max_tokens);
        // FUG-83 — 빈 registry / default thinking 자리 legacy 동등 회귀.
        // tools 가 *명시 등록 0건* 시 wire 의 `tools` 필드 부재 보장.
        assert!(req.tools.is_empty());
        // thinking = Off 시 provider 측 wire 부재 매핑 정합.
        assert_eq!(ThinkingLevel::Off, req.thinking);
    }

    #[tokio::test]
    async fn prepare_llm_context_uses_config_model_and_max_tokens() {
        // FUG-46: KernelConfig.{model, max_tokens} = Some(...) 시 LlmRequest 에
        //   *그대로 채움* 회귀. driver / Application 의 *명시* 자리.
        // arrange — AllowHooks + KernelConfig 의 model + max_tokens 명시.
        let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        harness.config.model = Some("test-model".into());
        harness.config.max_tokens = Some(4096);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — KernelConfig 의 값이 LlmRequest 에 *그대로* 흐름.
        assert!(matches!(result, Ok(())));
        let req = state.pending_llm_request.as_ref().expect("LlmRequest set");
        assert_eq!("test-model", req.model);
        assert_eq!(Some(4096), req.max_tokens);
    }

    #[tokio::test]
    async fn prepare_llm_context_wires_tool_registry_schemas_into_llm_request() {
        // FUG-83 — ToolRegistry 에 *명시 등록* 한 도구의 schema 가 LlmRequest.tools
        // 에 도달하는 회귀. 본 회귀 부재로 provider wire 의 `tools` 필드 누락이
        // silent 했음. driver / Application 이 registry 에 등록한 도구가 *그대로*
        // wire 합성 단계까지 흐르는 invariant 강제.
        // arrange — EchoTool 1 건 등록.
        let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + LlmRequest.tools 가 등록 schema 1 건 보유.
        assert!(matches!(result, Ok(())));
        let req = state.pending_llm_request.as_ref().expect("LlmRequest set");
        assert_eq!(1, req.tools.len());
        assert_eq!("echo", req.tools[0].name);
    }

    #[tokio::test]
    async fn prepare_llm_context_wires_config_thinking_into_llm_request() {
        // FUG-83 — KernelConfig.thinking = Extended { .. } 시 LlmRequest.thinking
        // 에 *그대로* 흐름 회귀. FUG-46 의 `model` / `max_tokens` 패턴 정합.
        // arrange — config.thinking 명시.
        let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        harness.config.thinking = ThinkingLevel::Extended {
            budget_tokens: 2048,
        };
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — LlmRequest.thinking 가 config 값 그대로.
        assert!(matches!(result, Ok(())));
        let req = state.pending_llm_request.as_ref().expect("LlmRequest set");
        assert_eq!(
            ThinkingLevel::Extended {
                budget_tokens: 2048
            },
            req.thinking
        );
    }

    #[tokio::test(start_paused = true)]
    async fn prepare_llm_context_hook_timeout_falls_back_to_default_passthrough() {
        // ζ-5b: transform_context 의 무한 sleep → hook_deadline timeout → fallback.
        // 결과적으로 stage 가 자연 종료 + LlmRequest set (messages 빈 — convert_to_llm
        // 의 fallback 도 빈 Vec 이지만 본 케이스는 default impl 호출 후 Vec 반환).
        // arrange — SlowTransformHooks + hook_deadline 50ms.
        let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks(SlowTransformHooks);
        harness.config.hook_deadline = Duration::from_millis(50);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) (자연 종료 — timeout 은 Stop 발사 아닌 fallback). state
        // pending_llm_request 가 *Some* 이지만 messages 는 SlowTransformHooks 의
        // convert_to_llm (default impl 으로 Vec::new() — 즉 0) 또는 SlowTransformHooks
        // 의 직접 impl (Vec::new()) → 0.
        assert!(matches!(result, Ok(())));
        let req = state.pending_llm_request.as_ref().expect("LlmRequest set");
        assert_eq!(0, req.messages.len());
    }

    #[tokio::test]
    async fn prepare_llm_context_cancel_pre_yields_external_abort() {
        // ζ-5b: 진입 전 cancel 발동 → 첫 cancel check 가 catch.
        // arrange — cancel pre-set.
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            prepare_llm_context(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + pending_llm_request 미set.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.pending_llm_request.is_none());
    }
}
