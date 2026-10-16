//! Event 시스템 — `AgentEvent<C>` 와 `MessageRef<C>`.
//!
//! kernel 의 broadcast channel item. `Arc` 기반 read-only view 로 cheap clone
//! + 다중 구독자 친화.

use std::sync::Arc;

use crate::commit::{Committed, Partial};
use crate::custom::CustomMsg;
use crate::ids::ToolCallId;
use crate::message::{AgentMessage, AssistantMessage};
use crate::tool::ToolOutcome;

/// 메시지의 read-only view — `Partial` 또는 `Committed`.
///
/// `broadcast::Sender(256)` 의 `Clone + 'static` 요구와 호환되어야 하므로
/// owned enum + `Arc`. lifetime 기반 view 는 broadcast clone 불가로 폐기됨.
///
/// `Arc::clone` 으로 cheap clone — 다중 구독자가 동시에 들고 있어도 ref count
/// 만 증가.
///
/// # 예시
///
/// ```
/// use std::sync::Arc;
/// use fug_types::{AssistantMessage, ContentBlock, MessageId, MessageRef, NoCustom, Partial, TextBlock};
///
/// let assistant = AssistantMessage {
///     id: MessageId("m_1".into()),
///     content: vec![ContentBlock::Text(TextBlock { text: "hi".into() })],
///     stop_reason: None,
///     usage: None,
/// };
/// let view: MessageRef<NoCustom> = MessageRef::Partial(Arc::new(Partial(assistant)));
/// assert!(matches!(view, MessageRef::Partial(_)));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageRef<C: CustomMsg> {
    /// Streaming partial — 아직 transcript 진입 전.
    Partial(Arc<Partial<AssistantMessage>>),
    /// Commit 완료 — transcript 진입 가능 메시지의 read-only view.
    Committed(Arc<Committed<AgentMessage<C>>>),
}

/// Kernel 이 broadcast 로 보내는 이벤트.
///
/// 10 variant — agent/turn/message/tool 4 lifecycle 의 시작/업데이트/끝.
/// `#[non_exhaustive]` 로 후속 variant 추가가 외부 listener 코드에 비파괴.
///
/// 외부 listener 는 `_ =>` arm 포함 강제 (컴파일러 요구).
///
/// # 예시
///
/// ```
/// use fug_types::{AgentEvent, NoCustom};
///
/// let event: AgentEvent<NoCustom> = AgentEvent::AgentStart;
/// assert!(matches!(event, AgentEvent::AgentStart));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AgentEvent<C: CustomMsg> {
    /// Run 시작.
    AgentStart,
    /// Turn 시작.
    TurnStart {
        /// 0부터 시작하는 turn index.
        turn_idx: u32,
    },
    /// Assistant 메시지의 첫 partial yield.
    MessageStart { message: MessageRef<C> },
    /// 누적된 streaming partial 의 read-only view.
    AssistantUpdate { message: MessageRef<C> },
    /// 메시지 commit 직후 transcript 갱신 시점.
    MessageEnd { message: MessageRef<C> },
    /// Tool 호출 시작.
    ToolStart {
        call_id: ToolCallId,
        name: String,
        arguments: String,
    },
    /// driver 가 정의하는 progress (현재는 식별자만).
    ToolUpdate { call_id: ToolCallId },
    /// Tool 호출 종료 (FUG-91). `outcome` 은 정상 / 실패 + raw error payload
    /// 자리 데이터. listener (loop / Application) 가 *exhaustive match* 자리
    /// `outcome.is_err()` 또는 `match` 자리 분기 — 기존 `is_error: bool` 의
    /// 자연 진화 (`ToolResult { is_error, details }` 의 errors-as-data 가
    /// `Ok` / `Err { summary }` 로 외부 표면화).
    ToolEnd {
        call_id: ToolCallId,
        outcome: ToolOutcome,
    },
    /// Turn 종료.
    TurnEnd { turn_idx: u32 },
    /// Run 종료 — listener 는 이후 더 이상 이벤트를 받지 않는다.
    AgentEnd,
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;
    use crate::content::{ContentBlock, TextBlock};
    use crate::custom::NoCustom;
    use crate::ids::MessageId;

    #[fixture]
    fn sample_message_id() -> MessageId {
        MessageId("m_1".into())
    }

    #[fixture]
    fn sample_text_block() -> TextBlock {
        TextBlock { text: "x".into() }
    }

    #[fixture]
    fn sample_assistant_message(
        sample_message_id: MessageId,
        sample_text_block: TextBlock,
    ) -> AssistantMessage {
        AssistantMessage {
            id: sample_message_id,
            content: vec![ContentBlock::Text(sample_text_block)],
            stop_reason: None,
            usage: None,
        }
    }

    #[fixture]
    fn sample_partial(
        sample_assistant_message: AssistantMessage,
    ) -> Arc<Partial<AssistantMessage>> {
        Arc::new(Partial(sample_assistant_message))
    }

    #[rstest]
    fn message_ref_partial_full_equality_through_arc_clone(
        sample_partial: Arc<Partial<AssistantMessage>>,
    ) {
        // arrange
        let expected: MessageRef<NoCustom> = MessageRef::Partial(sample_partial.clone());

        // act
        let actual: MessageRef<NoCustom> = MessageRef::Partial(sample_partial);

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn message_ref_committed_full_equality_through_arc_clone() {
        // arrange
        let committed = Arc::new(Partial(AgentMessage::<NoCustom>::User("hi".into())).commit());
        let expected: MessageRef<NoCustom> = MessageRef::Committed(committed.clone());

        // act
        let actual: MessageRef<NoCustom> = MessageRef::Committed(committed);

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn agent_event_lifecycle_sequence_preserves_order(
        sample_partial: Arc<Partial<AssistantMessage>>,
    ) {
        // arrange
        let expected: Vec<AgentEvent<NoCustom>> = vec![
            AgentEvent::AgentStart,
            AgentEvent::TurnStart { turn_idx: 0 },
            AgentEvent::MessageStart {
                message: MessageRef::Partial(sample_partial),
            },
            AgentEvent::TurnEnd { turn_idx: 0 },
            AgentEvent::AgentEnd,
        ];

        // act
        let actual = expected.clone();

        // assert — full sequence equality
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn agent_event_tool_lifecycle_full_equality() {
        // arrange
        let expected = AgentEvent::<NoCustom>::ToolStart {
            call_id: ToolCallId("c_1".into()),
            name: "n".into(),
            arguments: "{}".into(),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn message_ref_clone_shares_arc_storage(sample_partial: Arc<Partial<AssistantMessage>>) {
        // arrange
        let view: MessageRef<NoCustom> = MessageRef::Partial(sample_partial);

        // act
        let cloned = view.clone();

        // assert — Arc::ptr_eq 로 *같은 storage* 공유 검증
        match (&view, &cloned) {
            (MessageRef::Partial(left), MessageRef::Partial(right)) => {
                assert!(Arc::ptr_eq(left, right));
            }
            _ => panic!("expected both Partial variants"),
        }
    }
}
