//! `TaskHooks` — task 정책 `KernelHooks` 구현.
//!
//! 5 hook 중 `convert_to_llm` 과 `before_tool` 을 *override*. `before_tool` 은
//! [`ToolGate`] 가 주어졌을 때만 결정하고, 없으면 kernel default(모두 허용)와 같다.
//! 나머지 3 (`transform_context` / `after_tool` / `should_stop`) 는 kernel 의
//! *default 유지* — T-4 결정 (`should_stop: false`, 명시 cancellation 의 abort()
//! 표면에 의존).
//!
//! 후속:
//! - `after_tool` override = θ-2a (heavy cleanup 정책)
//! - `should_stop` override = θ-2a (task-specific termination 발견 시)
//!
//! `convert_to_llm` 본체:
//! - `system_prompt: Some(prompt)` 이면 `LlmMessage::System { content }` 를
//!   *결과 첫 자리* 에 prepend (T-10: default 없음 — 사용자 명시 필요).
//! - 각 transcript 메시지 변환은 `AgentMessage::to_llm_message` (fug-types)
//!   위임 — chat / task 공통 정책. 본체 매핑 변경 시 `crates/fug-types/src/message.rs`
//!   가 source of truth (FUG-39 에서 추출).

use std::sync::Arc;

use async_trait::async_trait;
use fug_kernel::{HookCtx, KernelHooks, ToolCallView};
use fug_types::{AgentMessage, BlockReason, Committed, CustomMsg, LlmMessage};

/// task 모드의 tool 호출 허용 여부 결정 — [`TaskHooks::before_tool`] 이 부른다.
///
/// task 는 사람에게 묻는 자리(prompt)가 없는 headless 모드라 결정은 *동기* 이고
/// 즉시 끝난다. `Some(reason)` 이면 호출은 실행되지 않고 오류 도구 결과로 LLM 에
/// 돌아간다(kernel 의 기존 차단 경로). 정책 내용(무엇을 허용할지)은 application
/// 측이 구현한다 — fug-loop 은 자리만 연다.
pub trait ToolGate: Send + Sync {
    /// `None` = 허용, `Some(reason)` = 차단.
    fn check(&self, call: &ToolCallView<'_>) -> Option<BlockReason>;
}

/// task 정책 hook bundle — `convert_to_llm` 만 override, 나머지 4 default.
///
/// `system_prompt` 가 `Some` 이면 `convert_to_llm` 결과의 첫 메시지로
/// `LlmMessage::System` 을 prepend. `None` (T-10 default) 이면 transcript 만 변환.
///
/// **non-generic** — `C` 는 `convert_to_llm` 의 *method 시그니처 안* 에만 등장.
/// struct 자체에 C-tag 부착은 *표면 일관성* 만 만들 뿐 (PhantomData 마커만 박힐
/// 뿐 실 type identity 가치 없음) → `KernelHooks<C> for TaskHooks` blanket impl
/// 로 *하나의 TaskHooks instance 가 모든 C* 에 대해 hook 역할.
///
/// # 예시
///
/// ```
/// use fug_loop::task::TaskHooks;
///
/// let hooks = TaskHooks::with_system_prompt("You compute things.");
/// assert_eq!(Some("You compute things.".to_string()), hooks.system_prompt);
/// ```
pub struct TaskHooks {
    /// `Some(prompt)` 일 때 LLM 호출의 첫 메시지로 `LlmMessage::System` prepend.
    /// T-10: default 없음 — task-specific 이라 사용자가 명시 설정.
    pub system_prompt: Option<String>,
    /// `Some(gate)` 이면 `before_tool` 이 매 호출을 gate 에 묻는다. `None` 이면
    /// kernel default(모두 허용) 그대로.
    pub tool_gate: Option<Arc<dyn ToolGate>>,
}

impl TaskHooks {
    /// system_prompt 없는 기본 인스턴스 (T-10 default 부재 정책).
    pub fn new() -> Self {
        Self {
            system_prompt: None,
            tool_gate: None,
        }
    }

    /// system_prompt 박힌 인스턴스.
    pub fn with_system_prompt(prompt: impl Into<String>) -> Self {
        Self {
            system_prompt: Some(prompt.into()),
            tool_gate: None,
        }
    }
}

impl Default for TaskHooks {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl<C: CustomMsg> KernelHooks<C> for TaskHooks {
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<C>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        let mut out = Vec::with_capacity(msgs.len() + usize::from(self.system_prompt.is_some()));
        if let Some(prompt) = &self.system_prompt {
            out.push(LlmMessage::System {
                content: prompt.clone(),
            });
        }
        for committed in msgs {
            if let Some(llm_msg) = committed.get().to_llm_message() {
                out.push(llm_msg);
            }
        }
        out
    }

    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        self.tool_gate.as_ref().and_then(|gate| gate.check(call))
    }

    // transform_context / after_tool / should_stop:
    // kernel default 유지 (T-4 should_stop = false). θ-2a 에서 override 진입.
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};
    use tokio_util::sync::CancellationToken;

    use fug_types::{
        AssistantMessage, ContentBlock, LlmContent, LlmStopReason, MessageId, NoCustom, Partial,
        TextBlock, ReasoningTraceBlock, ToolCallBlock, ToolCallId, ToolResult, Usage,
    };

    use super::*;

    #[fixture]
    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    fn committed_user(text: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::User(text.into())).commit()
    }

    fn committed_assistant_with_blocks(
        blocks: Vec<ContentBlock>,
    ) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
            id: MessageId("m_1".into()),
            content: blocks,
            stop_reason: Some(LlmStopReason::EndTurn),
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
            }),
        }))
        .commit()
    }

    fn committed_tool_result(call_id: &str, details: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::ToolResult(ToolResult {
            call_id: ToolCallId(call_id.into()),
            details: details.into(),
            is_error: false,
        }))
        .commit()
    }

    fn committed_custom() -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::Custom(NoCustom)).commit()
    }

    struct DenyBash;

    impl ToolGate for DenyBash {
        fn check(&self, call: &ToolCallView<'_>) -> Option<BlockReason> {
            (call.tool_name == "bash").then_some(BlockReason::PolicyViolation)
        }
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_before_tool_without_gate_allows(cancel: CancellationToken) {
        // arrange
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let view = ToolCallView::new("bash", r#"{"command":"rm -rf /"}"#);

        // act
        let decision = KernelHooks::<NoCustom>::before_tool(&hooks, &view, &ctx).await;

        // assert
        assert_eq!(None, decision);
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_before_tool_asks_gate(cancel: CancellationToken) {
        // arrange
        let mut hooks = TaskHooks::new();
        hooks.tool_gate = Some(Arc::new(DenyBash));
        let ctx = HookCtx::new(&cancel);
        let bash = ToolCallView::new("bash", r#"{"command":"ls"}"#);
        let read = ToolCallView::new("read", r#"{"path":"a"}"#);

        // act
        let bash_decision = KernelHooks::<NoCustom>::before_tool(&hooks, &bash, &ctx).await;
        let read_decision = KernelHooks::<NoCustom>::before_tool(&hooks, &read, &ctx).await;

        // assert
        assert_eq!(Some(BlockReason::PolicyViolation), bash_decision);
        assert_eq!(None, read_decision);
    }

    #[rstest]
    fn task_hooks_new_has_no_system_prompt() {
        // arrange + act
        let hooks = TaskHooks::new();

        // assert — T-10: default 부재 정책.
        assert!(hooks.system_prompt.is_none());
    }

    #[rstest]
    fn task_hooks_with_system_prompt_stores_value() {
        // arrange + act
        let hooks = TaskHooks::with_system_prompt("You compute things.");

        // assert
        assert_eq!(Some("You compute things.".to_string()), hooks.system_prompt);
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_empty_transcript_no_prompt_returns_empty(
        cancel: CancellationToken,
    ) {
        // arrange — blanket impl 이라 빈 slice 만으론 C 추론 불가, typed empty.
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert!(result.is_empty());
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_empty_transcript_with_prompt_returns_only_system(
        cancel: CancellationToken,
    ) {
        // arrange
        let hooks = TaskHooks::with_system_prompt("prompt");
        let ctx = HookCtx::new(&cancel);
        let msgs: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::System {
                content: "prompt".into()
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_user_message_maps_to_llm_user(cancel: CancellationToken) {
        // arrange
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_user("compute X")];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::User {
                content: "compute X".into()
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_prepends_system_prompt_when_set(
        cancel: CancellationToken,
    ) {
        // arrange
        let hooks = TaskHooks::with_system_prompt("be precise");
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_user("compute X")];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert — System 이 *첫 자리*, User 가 그 다음.
        assert_eq!(
            vec![
                LlmMessage::System {
                    content: "be precise".into()
                },
                LlmMessage::User {
                    content: "compute X".into()
                },
            ],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_assistant_translates_all_content_blocks(
        cancel: CancellationToken,
    ) {
        // arrange — text/thinking/tool_call interleaving 보존 + 1:1 변환 확인.
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let blocks = vec![
            ContentBlock::Text(TextBlock {
                text: "result: 42".into(),
            }),
            ContentBlock::ReasoningTrace(ReasoningTraceBlock {
                text: "thinking...".into(),
                signature: Some("sig".into()),
            }),
            ContentBlock::ToolCall(ToolCallBlock {
                id: ToolCallId("c_1".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            }),
        ];
        let msgs = vec![committed_assistant_with_blocks(blocks)];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::Assistant {
                content: vec![
                    LlmContent::Text {
                        text: "result: 42".into()
                    },
                    LlmContent::ReasoningTrace {
                        text: "thinking...".into(),
                        signature: Some("sig".into()),
                    },
                    LlmContent::ToolCall {
                        id: ToolCallId("c_1".into()),
                        name: "search".into(),
                        arguments: r#"{"q":"rust"}"#.into(),
                    },
                ],
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_tool_result_passes_through(cancel: CancellationToken) {
        // arrange
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_tool_result("c_1", r#"{"ok":true}"#)];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::ToolResult(ToolResult {
                call_id: ToolCallId("c_1".into()),
                details: r#"{"ok":true}"#.into(),
                is_error: false,
            })],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn task_hooks_convert_to_llm_skips_custom_variant(cancel: CancellationToken) {
        // arrange — User + Custom + User 시퀀스. Custom 은 skip 되어 user 만 2개.
        let hooks = TaskHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![
            committed_user("first"),
            committed_custom(),
            committed_user("second"),
        ];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![
                LlmMessage::User {
                    content: "first".into()
                },
                LlmMessage::User {
                    content: "second".into()
                },
            ],
            result,
        );
    }
}
