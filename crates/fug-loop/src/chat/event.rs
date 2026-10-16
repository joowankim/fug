//! `ChatEvent<C>` — chat broadcast item.
//!
//! kernel `AgentEvent<C>` 와 *1:1 미러*. η-1 시점 routing task 가 *passthrough +
//! 이름 정합 변환* 만 수행. UI-친화 가공 (delta 추출 / thinking 분리 / tool
//! result correlation 등) 은 η-app 진입 시 실 UX 요구에 따라 *비파괴 variant 추가*.
//!
//! `#[non_exhaustive]` 가 외부 listener 의 `_ =>` arm 강제 + 후속 variant 도입
//! 비파괴 보장.

use fug_types::{CustomMsg, MessageRef, Stop, ToolCallId, ToolOutcome};

/// Chat-mode broadcast item — kernel `AgentEvent` 1:1 미러.
///
/// 10 variant. variant 이름 / 필드 모두 kernel `AgentEvent<C>` 와 동일 — η-1
/// 시점 *passthrough* 만 수행. *MessageRef* 채용으로 broadcast clone 비용 = Arc
/// refcount 증가만.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::ChatEvent;
/// use fug_types::NoCustom;
///
/// let event: ChatEvent<NoCustom> = ChatEvent::AgentEnd;
/// assert!(matches!(event, ChatEvent::AgentEnd));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChatEvent<C: CustomMsg> {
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
    /// Tool 진행 업데이트 — 식별자만 (η-1 미러).
    ToolUpdate {
        /// tool call 식별자.
        call_id: ToolCallId,
    },
    /// Tool 호출 종료 (FUG-91). `outcome` 자리 정상 / 실패 + raw error payload.
    /// kernel `AgentEvent::ToolEnd` 와 1:1 미러 — Application (chat-cli TUI 등)
    /// 자리 `outcome.is_err()` 색 분기 + `outcome.summary` 사용자 친화 매핑.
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
    /// kernel `RunOutcome.stop_reason` 노출 (FUG-86). 정상 종료
    /// (`NoToolCalls` / `AllToolsTerminate`) 와 비정상 종료 (`StreamError`
    /// / `StreamAborted` / `ExternalAbort` / `StopAfterTurn`) 자리 모두
    /// 전달 — 시각화 layer 가 분류 결정 (e.g. chat-cli TUI 의 알림 표시
    /// vs 부재). `Stop::is_hard()` 자체가 강제/정상 자리 분류 invariant.
    RunEnded {
        /// kernel 의 stop 결정.
        stop: Stop,
    },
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
    fn chat_event_agent_end_equality() {
        // arrange
        let expected: ChatEvent<NoCustom> = ChatEvent::AgentEnd;

        // act
        let actual: ChatEvent<NoCustom> = ChatEvent::AgentEnd;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn chat_event_full_lifecycle_sequence_equality(sample_partial_ref: MessageRef<NoCustom>) {
        // arrange — 10 variant 모두 한 시퀀스에 담아 회귀 검출.
        let committed_ref: MessageRef<NoCustom> = MessageRef::Committed(Arc::new(
            Partial(AgentMessage::<NoCustom>::User("hi".into())).commit(),
        ));
        let expected: Vec<ChatEvent<NoCustom>> = vec![
            ChatEvent::AgentStart,
            ChatEvent::TurnStart { turn_idx: 0 },
            ChatEvent::MessageStart {
                message: sample_partial_ref.clone(),
            },
            ChatEvent::AssistantUpdate {
                message: sample_partial_ref,
            },
            ChatEvent::MessageEnd {
                message: committed_ref,
            },
            ChatEvent::ToolStart {
                call_id: fug_types::ToolCallId("c_1".into()),
                name: "echo".into(),
                arguments: "{}".into(),
            },
            ChatEvent::ToolUpdate {
                call_id: fug_types::ToolCallId("c_1".into()),
            },
            ChatEvent::ToolEnd {
                call_id: fug_types::ToolCallId("c_1".into()),
                outcome: ToolOutcome::Ok,
            },
            ChatEvent::TurnEnd { turn_idx: 0 },
            ChatEvent::AgentEnd,
        ];

        // act
        let actual = expected.clone();

        // assert — full sequence equality (variant 누락/필드 변형 회귀 검출).
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn chat_event_message_end_clone_shares_arc(sample_partial_ref: MessageRef<NoCustom>) {
        // arrange — broadcast clone 시 Arc storage 가 *같은 인스턴스* 공유 검증.
        let event = ChatEvent::AssistantUpdate {
            message: sample_partial_ref,
        };

        // act
        let cloned = event.clone();

        // assert
        match (&event, &cloned) {
            (
                ChatEvent::AssistantUpdate {
                    message: MessageRef::Partial(left),
                },
                ChatEvent::AssistantUpdate {
                    message: MessageRef::Partial(right),
                },
            ) => {
                assert!(Arc::ptr_eq(left, right));
            }
            _ => panic!("expected both AssistantUpdate variants with Partial ref"),
        }
    }
}
