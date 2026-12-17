//! IdleTask + prompts + tool registry 조립 — `app/task/mod.rs::prepare` 의 마지막
//! 단계 자리. `IdleTaskParams<L>` named-args 묶음 + `build_idle_task` builder
//! chain + `build_prompts` (resume 시 transcript prepend) + `build_task_tool_registry`
//! (`--no-default-tools` 분기).

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::LlmClient;
use std::sync::Arc;

use fug_loop::task::{IdleTask, TaskToolRegistry, ToolGate};
use fug_types::{AgentMessage, Committed, NoCustom, Partial, SessionId};

/// `--no-default-tools` flag 분기 — flag 부재 시 default 4 tool 등록된 registry,
/// 활성 시 빈 registry 반환 (FUG-63). run() 의 분기 자리를 *순수 함수* 로 추출 —
/// unit test 가능 자리 + invariant 명시.
///
/// 빈 registry 에 첫 등록이라 DuplicateName 발생 0 — `expect()` 정합 (ground-truth
/// § 6 *panic 은 프로그래머 오류*).
pub(super) fn build_task_tool_registry(no_default_tools: bool) -> TaskToolRegistry {
    let mut tools = TaskToolRegistry::new();
    if !no_default_tools {
        crate::app::shared::defaults::register_task_default_tools(&mut tools)
            .expect("default 4 tool register on empty registry — invariant");
    }
    tools
}

/// `build_idle_task` 의 인자 묶음 — chat-cli 의 `IdleParams` 와 *동일 shape*.
/// size-limits.md 의 *권장 ≤ 3* 정합 + named field 가독성 (호출처 자가 설명).
///
/// generic L: LlmClient — production 은 `AnthropicLlmClient`, test 는 `EmptyLlm`.
pub(super) struct IdleTaskParams<L: LlmClient + Send + 'static> {
    pub(super) llm: L,
    pub(super) persister: JsonlPersister,
    pub(super) session: SessionId,
    pub(super) system_prompt: Option<String>,
    pub(super) model: String,
    pub(super) max_tokens: u32,
    /// FUG-63 — `--no-default-tools` 부재 시 default 4 tool 등록된 registry,
    /// 활성 시 빈 registry. caller 가 분기 책임.
    pub(super) tools: TaskToolRegistry,
    /// `[task.permission]` 정책 — `TaskHooks::before_tool` 이 매 호출마다 묻는다.
    pub(super) tool_gate: Arc<dyn ToolGate>,
}

/// IdleTask builder — FUG-63 으로 `--no-default-tools` flag 부재 시 4 tool default
/// 등록 (caller 가 `tools` 필드에 조립 후 전달) + FUG-48 / FUG-51 의 `.model() +
/// .max_tokens()` 편의 chain.
pub(super) async fn build_idle_task<L>(params: IdleTaskParams<L>) -> IdleTask<NoCustom>
where
    L: LlmClient + Send + 'static,
{
    // FUG-48 / FUG-51 — `.model(...)` + `.max_tokens(...)` 편의 chain.
    // pick_max_tokens 가 CLI > config > DEFAULT_MAX_TOKENS fallback 보장 —
    // Anthropic Messages API 의 max_tokens *required* 자리 해소.
    let mut builder = IdleTask::<NoCustom>::builder()
        .llm(params.llm)
        .persister(params.persister)
        .session_id(params.session)
        .model(params.model)
        .max_tokens(params.max_tokens)
        .tools(params.tools)
        .tool_gate(params.tool_gate);
    if let Some(prompt) = params.system_prompt {
        builder = builder.system_prompt(prompt);
    }
    builder.build_with_persister().await
}

/// start 의 prompts 합성 — initial transcript (resume 시) + 새 user prompt.
pub(super) fn build_prompts(
    initial: Vec<Committed<AgentMessage<NoCustom>>>,
    user_prompt: String,
) -> Vec<Committed<AgentMessage<NoCustom>>> {
    let mut all = initial;
    all.push(Partial(AgentMessage::User(user_prompt)).commit());
    all
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn build_task_tool_registry_default_registers_four_tools() {
        // arrange + act — flag false.
        let registry = build_task_tool_registry(false);

        // assert — 4 default tool 등록 (chat 측과 동일 set, T-9 정합).
        assert_eq!(4, registry.len());
        assert!(registry.find("bash").is_some());
        assert!(registry.find("read").is_some());
        assert!(registry.find("write").is_some());
        assert!(registry.find("edit").is_some());
    }

    #[rstest]
    fn build_task_tool_registry_no_default_returns_empty() {
        // arrange + act — flag true (opt-out).
        let registry = build_task_tool_registry(true);

        // assert — registry 빈 상태.
        assert!(registry.is_empty());
        assert!(registry.find("bash").is_none());
    }

    #[rstest]
    fn build_prompts_appends_user_message_to_initial() {
        // arrange — initial transcript 2 메시지.
        let initial = vec![
            Partial(AgentMessage::<NoCustom>::User("hello".into())).commit(),
            Partial(AgentMessage::<NoCustom>::User("hi".into())).commit(),
        ];

        // act
        let actual = build_prompts(initial.clone(), "follow up".into());

        // assert — initial + 새 user message.
        assert_eq!(3, actual.len());
        match actual[2].get() {
            AgentMessage::User(text) => assert_eq!("follow up", text),
            other => panic!("expected User, got {other:?}"),
        }
    }

    #[rstest]
    #[tokio::test]
    async fn build_idle_task_with_system_prompt_branch() {
        // arrange — system_prompt Some 분기 + EmptyLlm + temp persister.
        let tmp = tempfile::tempdir().expect("tempdir");
        let persister = JsonlPersister::new(tmp.path());
        let session = SessionId("test_with_prompt".into());

        // act
        let idle = build_idle_task(IdleTaskParams {
            llm: fug_kernel::EmptyLlm,
            persister,
            session,
            system_prompt: Some("be precise".into()),
            model: "test-model".into(),
            max_tokens: 4096,
            tools: TaskToolRegistry::new(),
            tool_gate: Arc::new(crate::app::task::permission::TaskPermissionGate::from_section(
                &Default::default(),
            )),
        })
        .await;

        // assert — build 통과 + 명시 shutdown.
        idle.shutdown().await;
    }

    #[rstest]
    #[tokio::test]
    async fn build_idle_task_without_system_prompt_branch() {
        // arrange — system_prompt None 분기.
        let tmp = tempfile::tempdir().expect("tempdir");
        let persister = JsonlPersister::new(tmp.path());
        let session = SessionId("test_no_prompt".into());

        // act
        let idle = build_idle_task(IdleTaskParams {
            llm: fug_kernel::EmptyLlm,
            persister,
            session,
            system_prompt: None,
            model: "test-model".into(),
            max_tokens: 4096,
            tools: TaskToolRegistry::new(),
            tool_gate: Arc::new(crate::app::task::permission::TaskPermissionGate::from_section(
                &Default::default(),
            )),
        })
        .await;

        // assert
        idle.shutdown().await;
    }
}
