//! 메시지 모델 — `AssistantMessage`, `AgentMessage<C>` 와 부속 타입.

use crate::content::ContentBlock;
use crate::custom::CustomMsg;
use crate::ids::MessageId;
use crate::llm::LlmMessage;
use crate::tool::ToolResult;

/// LLM 호출의 token 사용량.
///
/// # 예시
///
/// ```
/// use fug_types::Usage;
///
/// let usage = Usage { input_tokens: 100, output_tokens: 42 };
/// assert_eq!(100, usage.input_tokens);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// LLM 이 보고한 stream 종료 사유 (provider 표준).
///
/// fug 의 `Stop` 과 다름 — `Stop` 은 *루프* 종료, `LlmStopReason` 은
/// *한 stream* 종료.
///
/// # 예시
///
/// ```
/// use fug_types::LlmStopReason;
///
/// let reason = LlmStopReason::ToolUse;
/// assert!(matches!(reason, LlmStopReason::ToolUse));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum LlmStopReason {
    EndTurn,
    MaxTokens,
    ToolUse,
    StopSequence,
}

/// Assistant 응답 메시지 — content array + stop reason + usage 메타.
///
/// content array 의 interleaving 보존은 `ContentBlock` 책임.
///
/// `usage`/`stop_reason` 이 `Option` 인 이유: provider 가 *값을 보고하지 않는*
/// 경우 (streaming 중간 chunk, mock LLM, 일부 사양) 와 *값이 0 또는 특정 variant*
/// 인 경우를 구분하기 위함.
///
/// # 예시
///
/// ```
/// use fug_types::{AssistantMessage, ContentBlock, MessageId, TextBlock};
///
/// let msg = AssistantMessage {
///     id: MessageId("m_1".into()),
///     content: vec![ContentBlock::Text(TextBlock { text: "hi".into() })],
///     stop_reason: None,
///     usage: None,
/// };
/// assert_eq!(1, msg.content.len());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AssistantMessage {
    pub id: MessageId,
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<LlmStopReason>,
    pub usage: Option<Usage>,
}

/// Transcript 에 들어가는 단위 메시지 — `AgentMessage<C>` (4-variant).
///
/// `C` 는 driver-specific 메시지 marker — kernel 은 *opaque* 로 들고 다니며
/// routing/의미 부여는 driver hook 책임.
///
/// `ToolResult` variant 는 *erased form* (`ToolResult<String>` — raw JSON details).
///
/// # 예시
///
/// ```
/// use fug_types::{AgentMessage, NoCustom};
///
/// let msg: AgentMessage<NoCustom> = AgentMessage::User("hello".into());
/// assert!(matches!(msg, AgentMessage::User(_)));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AgentMessage<C: CustomMsg> {
    /// 사용자 입력 — 단순 텍스트 (멀티모달은 `Custom` 으로 표현).
    User(String),
    Assistant(AssistantMessage),
    /// transcript 진입을 위해 details 가 raw JSON 으로 erased.
    ToolResult(ToolResult<String>),
    /// Driver-specific 메시지 침투 포인트.
    Custom(C),
}

impl<C: CustomMsg> AgentMessage<C> {
    /// transcript 의 한 메시지를 *LLM 경계 표현* (`LlmMessage`) 으로 변환.
    ///
    /// `Custom` variant 는 `None` 반환 — driver-specific 메시지는 LLM 전송
    /// 대상 아님 (mode 가 자기 정책으로 처리). 본 정책은 chat-loop / task-loop
    /// *공통* (FUG-39 시점 동일 정책 확인 후 추출).
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::{AgentMessage, LlmMessage, NoCustom};
    ///
    /// let user = AgentMessage::<NoCustom>::User("hi".into());
    /// assert_eq!(
    ///     Some(LlmMessage::User { content: "hi".into() }),
    ///     user.to_llm_message(),
    /// );
    ///
    /// let custom = AgentMessage::<NoCustom>::Custom(NoCustom);
    /// assert!(custom.to_llm_message().is_none());
    /// ```
    pub fn to_llm_message(&self) -> Option<LlmMessage> {
        match self {
            AgentMessage::User(text) => Some(LlmMessage::User {
                content: text.clone(),
            }),
            AgentMessage::Assistant(am) => Some(LlmMessage::Assistant {
                content: am.content.iter().map(ContentBlock::to_llm_content).collect(),
            }),
            AgentMessage::ToolResult(tr) => Some(LlmMessage::ToolResult(tr.clone())),
            AgentMessage::Custom(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;
    use crate::content::TextBlock;
    use crate::custom::NoCustom;
    use crate::ids::ToolCallId;

    #[fixture]
    fn sample_message_id() -> MessageId {
        MessageId("m_1".into())
    }

    #[fixture]
    fn sample_text_block() -> TextBlock {
        TextBlock { text: "x".into() }
    }

    #[fixture]
    fn sample_usage() -> Usage {
        Usage {
            input_tokens: 1,
            output_tokens: 2,
        }
    }

    #[fixture]
    fn sample_assistant_message(
        sample_message_id: MessageId,
        sample_text_block: TextBlock,
        sample_usage: Usage,
    ) -> AssistantMessage {
        AssistantMessage {
            id: sample_message_id,
            content: vec![ContentBlock::Text(sample_text_block)],
            stop_reason: Some(LlmStopReason::EndTurn),
            usage: Some(sample_usage),
        }
    }

    #[fixture]
    fn sample_tool_call_id() -> ToolCallId {
        ToolCallId("c".into())
    }

    #[fixture]
    fn sample_tool_result_string(sample_tool_call_id: ToolCallId) -> ToolResult<String> {
        ToolResult {
            call_id: sample_tool_call_id,
            details: r#"{"ok":true}"#.into(),
            is_error: false,
        }
    }

    #[rstest]
    fn usage_full_equality() {
        // arrange
        let expected = Usage {
            input_tokens: 10,
            output_tokens: 20,
        };

        // act
        let actual = Usage {
            input_tokens: 10,
            output_tokens: 20,
        };

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn assistant_message_full_equality_through_clone(sample_assistant_message: AssistantMessage) {
        // arrange
        let expected = sample_assistant_message.clone();

        // act
        let actual = sample_assistant_message;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn agent_message_user_full_equality() {
        // arrange
        let expected: AgentMessage<NoCustom> = AgentMessage::User("hi".into());

        // act
        let actual: AgentMessage<NoCustom> = AgentMessage::User("hi".into());

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn agent_message_tool_result_carries_erased_details(
        sample_tool_result_string: ToolResult<String>,
    ) {
        // arrange
        let expected: AgentMessage<NoCustom> =
            AgentMessage::ToolResult(sample_tool_result_string.clone());

        // act
        let actual: AgentMessage<NoCustom> = AgentMessage::ToolResult(sample_tool_result_string);

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn agent_message_custom_carries_marker() {
        // arrange
        let expected: AgentMessage<NoCustom> = AgentMessage::Custom(NoCustom);

        // act
        let actual: AgentMessage<NoCustom> = AgentMessage::Custom(NoCustom);

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn to_llm_message_user_maps_to_llm_user() {
        // arrange
        let msg: AgentMessage<NoCustom> = AgentMessage::User("hi".into());

        // act
        let actual = msg.to_llm_message();

        // assert
        assert_eq!(
            Some(LlmMessage::User {
                content: "hi".into()
            }),
            actual,
        );
    }

    #[rstest]
    fn to_llm_message_assistant_translates_content_blocks(
        sample_assistant_message: AssistantMessage,
    ) {
        // arrange — assistant 의 content 가 [Text("x")].
        let msg: AgentMessage<NoCustom> = AgentMessage::Assistant(sample_assistant_message);

        // act
        let actual = msg.to_llm_message();

        // assert — LlmMessage::Assistant 의 content 가 [LlmContent::Text { text: "x" }].
        assert_eq!(
            Some(LlmMessage::Assistant {
                content: vec![crate::llm::LlmContent::Text { text: "x".into() }],
            }),
            actual,
        );
    }

    #[rstest]
    fn to_llm_message_tool_result_passes_through(
        sample_tool_result_string: ToolResult<String>,
    ) {
        // arrange
        let msg: AgentMessage<NoCustom> = AgentMessage::ToolResult(sample_tool_result_string.clone());

        // act
        let actual = msg.to_llm_message();

        // assert
        assert_eq!(Some(LlmMessage::ToolResult(sample_tool_result_string)), actual);
    }

    #[rstest]
    fn to_llm_message_custom_returns_none() {
        // arrange — chat/task 공통 정책: Custom 메시지는 LLM 전송 대상 아님.
        let msg: AgentMessage<NoCustom> = AgentMessage::Custom(NoCustom);

        // act
        let actual = msg.to_llm_message();

        // assert
        assert!(actual.is_none());
    }

    #[cfg(feature = "serde")]
    mod serde_tests {
        //! η-2c — serde round-trip 회귀.
        //!
        //! `AgentMessage<NoCustom>` 의 모든 variant + 부속 타입 (AssistantMessage,
        //! ContentBlock 의 3 variant, ToolResult<String>, NoCustom) 이 함께
        //! 회귀 검증되는 *합산 테스트* — fug-jsonl-persister 의 *jsonl 한 줄
        //! save/load* 가 본 round-trip 위에 박힘.

        use super::*;
        use crate::Partial;
        use crate::content::{TextBlock, ToolCallBlock};

        fn round_trip(msg: AgentMessage<NoCustom>) {
            // act — JSON 직렬화 후 Partial 로 deserialize → commit (실 load 경로 simulation).
            let json = serde_json::to_string(&msg).expect("serialize");
            let restored_partial: Partial<AgentMessage<NoCustom>> =
                serde_json::from_str(&json).expect("deserialize Partial");
            let committed = restored_partial.commit();

            // assert
            assert_eq!(&msg, committed.get());
        }

        #[rstest]
        fn agent_message_user_round_trips() {
            round_trip(AgentMessage::User("hello".into()));
        }

        #[rstest]
        fn agent_message_assistant_round_trips() {
            round_trip(AgentMessage::Assistant(AssistantMessage {
                id: MessageId("m_1".into()),
                content: vec![
                    ContentBlock::Text(TextBlock { text: "hi".into() }),
                    ContentBlock::ToolCall(ToolCallBlock {
                        id: ToolCallId("c_1".into()),
                        name: "search".into(),
                        arguments: r#"{"q":"rust"}"#.into(),
                    }),
                ],
                stop_reason: Some(LlmStopReason::ToolUse),
                usage: Some(Usage {
                    input_tokens: 10,
                    output_tokens: 20,
                }),
            }));
        }

        #[rstest]
        fn agent_message_tool_result_round_trips() {
            round_trip(AgentMessage::ToolResult(ToolResult {
                call_id: ToolCallId("c_1".into()),
                details: r#"{"ok":true}"#.into(),
                is_error: false,
            }));
        }

        #[rstest]
        fn agent_message_custom_round_trips() {
            round_trip(AgentMessage::Custom(NoCustom));
        }
    }
}
