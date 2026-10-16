//! S2 재귀 depth 2 — parent → child (SubAgentTool 등록) → grandchild (sub-agent
//! tool 없음). 3-level transcript 의 *answer 정합* 검증.
//!
//! 재귀 spawn 패턴 검증: child 의 factory 가 자기 IdleTask 의 TaskToolRegistry 에
//! *또 다른 SubAgentTool (grandchild factory)* 를 등록 → 무한 재귀 아닌 *명시 깊이*
//! 자연 표현 (별 메커니즘 0).

use std::sync::Arc;

use async_trait::async_trait;
use rstest::rstest;

use fug_kernel::LlmStreamEvent;
use fug_tools::subagent::{SubAgentFactory, SubAgentResult, SubAgentTool};
use fug_loop::task::testing::{single_reply, MockClock, MultiTurnMockLlm};
use fug_loop::task::{IdleTask, TaskToolRegistry};
use fug_types::{AgentMessage, LlmStopReason, MessageId, NoCustom, Stop, ToolCallId};

const CHILD_TOOL_NAME: &str = "child_agent";
const GRANDCHILD_TOOL_NAME: &str = "grandchild_agent";
const GRANDCHILD_ANSWER: &str = "leaf result";

struct GrandchildFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for GrandchildFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        // grandchild — leaf, sub-agent 도구 없음, 단일 text reply.
        IdleTask::<NoCustom>::builder()
            .llm(single_reply(GRANDCHILD_ANSWER))
            .clock(MockClock)
            .build()
            .await
    }
}

/// child 의 LLM — turn 1: grandchild 호출, turn 2: final text reply.
fn child_llm() -> MultiTurnMockLlm {
    MultiTurnMockLlm::new(vec![
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_c1".into()),
            }),
            Ok(LlmStreamEvent::ToolCallChunk {
                id: ToolCallId("c_gc".into()),
                name_delta: Some(GRANDCHILD_TOOL_NAME.into()),
                args_delta: Some(r#"{"prompt":"compute leaf"}"#.into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::ToolUse,
                usage: None,
            }),
        ],
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_c2".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "child final".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ],
    ])
}

struct ChildFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for ChildFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        // child 의 TaskToolRegistry 에 *grandchild SubAgentTool* 등록 — 재귀 spawn.
        let grandchild_tool = SubAgentTool::<NoCustom>::new(
            GRANDCHILD_TOOL_NAME,
            "Leaf sub-agent.",
            Arc::new(GrandchildFactory),
        );
        let mut tools = TaskToolRegistry::new();
        tools
            .register(grandchild_tool)
            .expect("grandchild SubAgentTool register OK");

        IdleTask::<NoCustom>::builder()
            .llm(child_llm())
            .clock(MockClock)
            .tools(tools)
            .build()
            .await
    }
}

/// parent 의 LLM — turn 1: child 호출, turn 2: final reply.
fn parent_llm() -> MultiTurnMockLlm {
    MultiTurnMockLlm::new(vec![
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_p1".into()),
            }),
            Ok(LlmStreamEvent::ToolCallChunk {
                id: ToolCallId("c_child".into()),
                name_delta: Some(CHILD_TOOL_NAME.into()),
                args_delta: Some(r#"{"prompt":"delegate to child"}"#.into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::ToolUse,
                usage: None,
            }),
        ],
        vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_p2".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "parent final".into(),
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
async fn parent_child_grandchild_recursion_propagates_child_final_text_as_answer() {
    // arrange — parent 에 child SubAgentTool 등록 (factory 가 child IdleTask 빌드
    //   + child IdleTask 의 TaskToolRegistry 에 grandchild SubAgentTool 등록).
    let child_tool = SubAgentTool::<NoCustom>::new(
        CHILD_TOOL_NAME,
        "Delegate to child agent.",
        Arc::new(ChildFactory),
    );
    let mut parent_tools = TaskToolRegistry::new();
    parent_tools
        .register(child_tool)
        .expect("child SubAgentTool register OK");
    let parent: IdleTask<NoCustom> = IdleTask::builder()
        .llm(parent_llm())
        .clock(MockClock)
        .tools(parent_tools)
        .build()
        .await;

    // act
    let active = parent.start_with_text("kick off").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — parent NoToolCalls (turn 2 EndTurn).
    assert!(
        matches!(outcome.run_outcome.stop_reason, Stop::NoToolCalls),
        "parent ends with NoToolCalls. got: {:?}",
        outcome.run_outcome.stop_reason,
    );

    // assert — parent transcript 안 child SubAgentTool 의 ToolResult details 가
    //   *child 의 turn 2 final text* ("child final") 를 answer 로 가진다.
    //   (child 가 자기 grandchild 의 답을 받아 자기 final reply 를 만든 결과 —
    //    재귀 spawn 의 layered answer 정합.)
    let parent_tool_result = outcome
        .run_outcome
        .final_messages
        .iter()
        .find_map(|committed| match committed.get() {
            AgentMessage::ToolResult(tr) if tr.call_id == ToolCallId("c_child".into()) => {
                Some(tr.details.clone())
            }
            _ => None,
        })
        .expect("ToolResult for child agent must appear");

    let child_result: SubAgentResult = serde_json::from_str(&parent_tool_result)
        .expect("child's SubAgentResult must deserialize");

    assert_eq!(Some("child final".into()), child_result.answer);
    assert_eq!("no_tool_calls", child_result.stop_reason);
    assert!(!child_result.is_hard_stop);
}
