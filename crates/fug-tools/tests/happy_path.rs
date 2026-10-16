//! S1 happy path — parent task 가 SubAgentTool 호출 1회 → sub-agent 1 turn →
//! answer 반환. ToolResult details JSON 의 SubAgentResult 형태 *자동 어서션*
//! (수작업 검증 흡수 — 통합 테스트 안 serde 검증).

use std::sync::Arc;

use async_trait::async_trait;
use rstest::rstest;

use fug_kernel::LlmStreamEvent;
use fug_tools::subagent::{SubAgentFactory, SubAgentResult, SubAgentTool};
use fug_loop::task::testing::{single_reply, MockClock, MultiTurnMockLlm};
use fug_loop::task::{IdleTask, TaskToolRegistry};
use fug_types::{AgentMessage, LlmStopReason, MessageId, NoCustom, Stop, ToolCallId};

const SUB_AGENT_NAME: &str = "sub_agent";
const SUB_AGENT_ANSWER: &str = "I am sub answer";

struct ChildFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for ChildFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        IdleTask::<NoCustom>::builder()
            .llm(single_reply(SUB_AGENT_ANSWER))
            .clock(MockClock)
            .build()
            .await
    }
}

/// parent 의 multi-turn mock LLM — turn 1: sub_agent 도구 호출, turn 2: final
/// text reply (NoToolCalls 종료).
fn parent_llm() -> MultiTurnMockLlm {
    MultiTurnMockLlm::new(vec![
        // turn 1 — ToolCallChunk(sub_agent, {"prompt":"do X"}).
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_p1".into()),
            }),
            Ok(LlmStreamEvent::ToolCallChunk {
                id: ToolCallId("c_sub".into()),
                name_delta: Some(SUB_AGENT_NAME.into()),
                args_delta: Some(r#"{"prompt":"do X"}"#.into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::ToolUse,
                usage: None,
            }),
        ],
        // turn 2 — final text reply, NoToolCalls 종료.
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_p2".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "parent done".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ],
    ])
}

#[rstest]
#[tokio::test]
async fn parent_invokes_sub_agent_and_tool_result_details_match_sub_agent_result_shape() {
    // arrange — parent 에 SubAgentTool 등록 (factory 는 child template).
    let factory: Arc<dyn SubAgentFactory<NoCustom>> = Arc::new(ChildFactory);
    let tool = SubAgentTool::<NoCustom>::new(SUB_AGENT_NAME, "Spawn a sub-agent.", factory);
    let mut tools = TaskToolRegistry::new();
    tools
        .register(tool)
        .expect("SubAgentTool register OK in TaskToolRegistry");

    let parent: IdleTask<NoCustom> = IdleTask::builder()
        .llm(parent_llm())
        .clock(MockClock)
        .tools(tools)
        .build()
        .await;

    // act — parent run → outcome 수령.
    let active = parent.start_with_text("call sub").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — parent 는 NoToolCalls 종료 (turn 2 EndTurn 정합).
    assert!(
        matches!(outcome.run_outcome.stop_reason, Stop::NoToolCalls),
        "parent ends with NoToolCalls. got: {:?}",
        outcome.run_outcome.stop_reason,
    );

    // assert — final_messages 안 SubAgentTool 의 ToolResult details (raw JSON) 이
    // `SubAgentResult` 로 deserialize + 3 field 정합.
    let tool_result_details = outcome
        .run_outcome
        .final_messages
        .iter()
        .find_map(|committed| match committed.get() {
            AgentMessage::ToolResult(tr) if tr.call_id == ToolCallId("c_sub".into()) => {
                Some(tr.details.clone())
            }
            _ => None,
        })
        .expect("ToolResult for sub_agent call must appear in final transcript");

    let sub_result: SubAgentResult = serde_json::from_str(&tool_result_details)
        .expect("ToolResult details must deserialize as SubAgentResult");

    assert_eq!(Some(SUB_AGENT_ANSWER.into()), sub_result.answer);
    assert_eq!("no_tool_calls", sub_result.stop_reason);
    assert!(
        !sub_result.is_hard_stop,
        "soft stop (NoToolCalls) → is_hard_stop = false. got: {sub_result:?}"
    );
}
