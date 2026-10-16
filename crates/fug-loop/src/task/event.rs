//! `TaskEvent<C>` — task broadcast item.
//!
//! kernel `AgentEvent<C>` 와 *1:1 미러*. θ-1 시점 routing task 가 *passthrough +
//! 이름 정합 변환* 만 수행. task-specific 가공 (progress milestone / partial result
//! 등) 은 θ-app / sub-mode 진입 시 실 UX 요구에 따라 *비파괴 variant 추가*.
//!
//! η-1 의 `ChatEvent` 와 *동일 shape* — T-6/T-11 결정. 두 mode 의 도메인 분리
//! (chat 의 variant 진화가 task 에 영향 0, 반대도) 를 위해 별 enum.
//!
//! `#[non_exhaustive]` 가 외부 listener 의 `_ =>` arm 강제 + 후속 variant 도입
//! 비파괴 보장.

use fug_types::{CustomMsg, MessageRef, ToolCallId, ToolOutcome};

/// Task-mode broadcast item — kernel `AgentEvent` 1:1 미러.
///
/// 10 variant. variant 이름 / 필드 모두 kernel `AgentEvent<C>` 와 동일 — θ-1
/// 시점 *passthrough* 만 수행. `MessageRef` 채용으로 broadcast clone 비용 = Arc
/// refcount 증가만.
///
/// # 예시
///
/// ```
/// use fug_loop::task::TaskEvent;
/// use fug_types::NoCustom;
///
/// let event: TaskEvent<NoCustom> = TaskEvent::AgentEnd;
/// assert!(matches!(event, TaskEvent::AgentEnd));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TaskEvent<C: CustomMsg> {
    /// Run 시작.
    AgentStart,
    /// Turn 시작 (0부터 시작).
    TurnStart {
        /// turn index.
        turn_idx: u32,
    },
    /// Assistant 메시지의 첫 partial yield.
    MessageStart {
        /// `MessageRef::Partial` (Arc 기반 read-only view).
        message: MessageRef<C>,
    },
    /// 누적된 streaming partial 의 read-only view.
    AssistantUpdate {
        /// `MessageRef::Partial` — 누적 view.
        message: MessageRef<C>,
    },
    /// 메시지 commit 직후 transcript 갱신 시점.
    MessageEnd {
        /// `MessageRef::Committed` — 영속 view.
        message: MessageRef<C>,
    },
    /// Tool 호출 시작.
    ToolStart {
        /// tool call 식별자.
        call_id: ToolCallId,
        /// 도구 이름.
        name: String,
        /// LLM 이 emit 한 raw JSON args.
        arguments: String,
    },
    /// Tool 진행 업데이트 — 식별자만 (θ-1 미러).
    ToolUpdate {
        /// tool call 식별자.
        call_id: ToolCallId,
    },
    /// Tool 호출 종료 (FUG-91). `outcome` 자리 정상 / 실패 + raw error payload.
    /// kernel `AgentEvent::ToolEnd` 와 1:1 미러 — task-cli stderr 자리
    /// `outcome.is_err()` 분기 (user-facing summary 형식은 별 task 후속).
    ToolEnd {
        /// tool call 식별자.
        call_id: ToolCallId,
        /// 정상 / 실패 + raw error payload.
        outcome: ToolOutcome,
    },
    /// Turn 종료.
    TurnEnd {
        /// turn index.
        turn_idx: u32,
    },
    /// Run 종료 — listener 는 이후 더 이상 이벤트를 받지 않는다.
    AgentEnd,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rstest::{fixture, rstest};

    use fug_types::{
        AgentMessage, AssistantMessage, ContentBlock, MessageId, NoCustom, Partial, TextBlock,
    };

    use super::*;

    #[fixture]
    fn sample_assistant_message() -> AssistantMessage {
        AssistantMessage {
            id: MessageId("m_1".into()),
            content: vec![ContentBlock::Text(TextBlock { text: "hi".into() })],
            stop_reason: None,
            usage: None,
        }
    }

    #[fixture]
    fn sample_partial_ref(sample_assistant_message: AssistantMessage) -> MessageRef<NoCustom> {
        MessageRef::Partial(Arc::new(Partial(sample_assistant_message)))
    }

    #[rstest]
    fn task_event_agent_end_equality() {
        // arrange
        let expected: TaskEvent<NoCustom> = TaskEvent::AgentEnd;

        // act
        let actual: TaskEvent<NoCustom> = TaskEvent::AgentEnd;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn task_event_full_lifecycle_sequence_equality(sample_partial_ref: MessageRef<NoCustom>) {
        // arrange — 10 variant 모두 한 시퀀스에 담아 회귀 검출.
        let committed_ref: MessageRef<NoCustom> = MessageRef::Committed(Arc::new(
            Partial(AgentMessage::<NoCustom>::User("hi".into())).commit(),
        ));
        let expected: Vec<TaskEvent<NoCustom>> = vec![
            TaskEvent::AgentStart,
            TaskEvent::TurnStart { turn_idx: 0 },
            TaskEvent::MessageStart {
                message: sample_partial_ref.clone(),
            },
            TaskEvent::AssistantUpdate {
                message: sample_partial_ref,
            },
            TaskEvent::MessageEnd {
                message: committed_ref,
            },
            TaskEvent::ToolStart {
                call_id: fug_types::ToolCallId("c_1".into()),
                name: "echo".into(),
                arguments: "{}".into(),
            },
            TaskEvent::ToolUpdate {
                call_id: fug_types::ToolCallId("c_1".into()),
            },
            TaskEvent::ToolEnd {
                call_id: fug_types::ToolCallId("c_1".into()),
                outcome: ToolOutcome::Ok,
            },
            TaskEvent::TurnEnd { turn_idx: 0 },
            TaskEvent::AgentEnd,
        ];

        // act
        let actual = expected.clone();

        // assert — full sequence equality (variant 누락/필드 변형 회귀 검출).
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn task_event_assistant_update_clone_shares_arc(sample_partial_ref: MessageRef<NoCustom>) {
        // arrange — broadcast clone 시 Arc storage 가 *같은 인스턴스* 공유 검증.
        let event = TaskEvent::AssistantUpdate {
            message: sample_partial_ref,
        };

        // act
        let cloned = event.clone();

        // assert
        match (&event, &cloned) {
            (
                TaskEvent::AssistantUpdate {
                    message: MessageRef::Partial(left),
                },
                TaskEvent::AssistantUpdate {
                    message: MessageRef::Partial(right),
                },
            ) => {
                assert!(Arc::ptr_eq(left, right));
            }
            _ => panic!("expected both AssistantUpdate variants with Partial ref"),
        }
    }
}
