//! `Extractor` — task outcome 후처리 trait + `LastAssistantTextExtractor` default.
//!
//! T-5 결정: task-loop 는 *최종 결과 텍스트 추출* 이 흔한 use case. chat 은
//! stream 자체가 UX 라 outcome 후처리 부재. task 는 batch / 자동화 라 *최종
//! 결과* 가 UX.
//!
//! Routing task 가 kernel `RunOutcome` 수신 시 `Extractor::extract` 호출 →
//! `TaskOutcome { run_outcome, extracted }` 합성 → application 으로 forward.
//!
//! ## 교체 가능성
//!
//! `IdleTaskBuilder::extractor(...)` chain method 가 진입점. custom extractor
//! 패턴: JSON parsing / regex 추출 / structured output 등 task-specific.
//!
//! ## Send + Sync bound
//!
//! routing task (tokio spawn) 가 cross-thread 호출 → `Arc<dyn Extractor<C>>` 로
//! 저장. extractor 자체는 *stateless* 권장 — mutable state 보유 시 `&self` method
//! signature 에 막힘.

use fug_types::{AgentMessage, Committed, ContentBlock, CustomMsg, TextBlock};

/// transcript 에서 *결과 텍스트* 를 추출하는 trait.
///
/// `extract(&self, transcript) -> Option<String>`:
/// - `Some(text)` — 추출 성공.
/// - `None` — 추출 실패 (e.g., abort 직후 final assistant 메시지 부재, 또는
///   transcript 전체에서 매칭 부재).
///
/// `Error` 표현 없음 — 추출 자체는 *순수 함수* 라 panic / error 표면 0. fug-loop::task
/// 측 panic 부재가 책임. custom impl 의 panic 은 *사용자 책임*.
pub trait Extractor<C: CustomMsg>: Send + Sync {
    /// 최종 transcript 에서 결과 텍스트 추출.
    fn extract(&self, transcript: &[Committed<AgentMessage<C>>]) -> Option<String>;
}

/// 가장 흔한 패턴 — *마지막 assistant 메시지* 의 *모든 text block concat*.
///
/// 알고리즘:
/// 1. transcript 를 *역순* 으로 스캔.
/// 2. 첫 번째 `AgentMessage::Assistant(am)` 를 찾음.
/// 3. `am.content` 의 모든 `ContentBlock::Text(...)` 의 `text` 를 *순서대로* concat.
/// 4. 결과 string 이 비어있으면 `None`, 아니면 `Some(text)`.
///
/// *tool_use only turn* (text block 0 개) 은 `None` — 그 turn 위로 더 거슬러
/// 올라가 *직전 assistant text* 를 찾지 않음 (단순 정책 — *마지막* 만 본다).
///
/// # 예시
///
/// ```
/// use fug_loop::task::{Extractor, LastAssistantTextExtractor};
/// use fug_types::{
///     AgentMessage, AssistantMessage, Committed, ContentBlock, MessageId,
///     NoCustom, Partial, TextBlock,
/// };
///
/// let extractor = LastAssistantTextExtractor;
/// let msg = Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
///     id: MessageId("m_1".into()),
///     content: vec![ContentBlock::Text(TextBlock { text: "done".into() })],
///     stop_reason: None,
///     usage: None,
/// }))
/// .commit();
/// let transcript: Vec<Committed<AgentMessage<NoCustom>>> = vec![msg];
///
/// assert_eq!(Some("done".to_string()), extractor.extract(&transcript));
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct LastAssistantTextExtractor;

impl<C: CustomMsg> Extractor<C> for LastAssistantTextExtractor {
    fn extract(&self, transcript: &[Committed<AgentMessage<C>>]) -> Option<String> {
        for committed in transcript.iter().rev() {
            if let AgentMessage::Assistant(am) = committed.get() {
                let mut text = String::new();
                for block in &am.content {
                    if let ContentBlock::Text(TextBlock { text: t }) = block {
                        text.push_str(t);
                    }
                }
                // *직전 assistant* 까지 거슬러 올라가지 않음 (단순 정책).
                return if text.is_empty() { None } else { Some(text) };
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use fug_types::{
        AssistantMessage, ContentBlock, MessageId, NoCustom, Partial, TextBlock, ReasoningTraceBlock,
        ToolCallBlock, ToolCallId, ToolResult, Usage,
    };

    use super::*;

    fn assistant_with_blocks(blocks: Vec<ContentBlock>) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
            id: MessageId("m_1".into()),
            content: blocks,
            stop_reason: None,
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
            }),
        }))
        .commit()
    }

    fn user(text: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::User(text.into())).commit()
    }

    fn tool_result(call_id: &str, details: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::ToolResult(ToolResult {
            call_id: ToolCallId(call_id.into()),
            details: details.into(),
            is_error: false,
        }))
        .commit()
    }

    #[rstest]
    fn last_assistant_text_extractor_empty_transcript_returns_none() {
        // arrange
        let extractor = LastAssistantTextExtractor;
        let transcript: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert!(result.is_none());
    }

    #[rstest]
    fn last_assistant_text_extractor_user_only_returns_none() {
        // arrange — assistant 메시지 부재.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![user("hi")];

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert!(result.is_none());
    }

    #[rstest]
    fn last_assistant_text_extractor_assistant_with_text_returns_concat() {
        // arrange — 2 text block 이 concat 되어야.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![assistant_with_blocks(vec![
            ContentBlock::Text(TextBlock {
                text: "hello ".into(),
            }),
            ContentBlock::Text(TextBlock {
                text: "world".into(),
            }),
        ])];

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert_eq!(Some("hello world".to_string()), result);
    }

    #[rstest]
    fn last_assistant_text_extractor_tool_use_only_returns_none() {
        // arrange — assistant 메시지가 tool_call 만 (text block 0) → None.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![assistant_with_blocks(vec![ContentBlock::ToolCall(
            ToolCallBlock {
                id: ToolCallId("c_1".into()),
                name: "search".into(),
                arguments: "{}".into(),
            },
        )])];

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert!(result.is_none());
    }

    #[rstest]
    fn last_assistant_text_extractor_thinking_only_returns_none() {
        // arrange — thinking block 은 text 추출 대상 아님.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![assistant_with_blocks(vec![ContentBlock::ReasoningTrace(
            ReasoningTraceBlock {
                text: "thinking...".into(),
                signature: None,
            },
        )])];

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert!(result.is_none());
    }

    #[rstest]
    fn last_assistant_text_extractor_finds_last_assistant_skipping_later_user_or_tool_result() {
        // arrange — 마지막 메시지가 user/tool_result 라도 직전 assistant 의 text 추출.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![
            user("compute X"),
            assistant_with_blocks(vec![ContentBlock::Text(TextBlock {
                text: "result: 42".into(),
            })]),
            user("ignored"),
            tool_result("c_1", "tool reply"),
        ];

        // act
        let result = extractor.extract(&transcript);

        // assert
        assert_eq!(Some("result: 42".to_string()), result);
    }

    #[rstest]
    fn last_assistant_text_extractor_picks_most_recent_assistant_when_multiple() {
        // arrange — assistant 2개 있을 때 *마지막* 만 사용.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![
            assistant_with_blocks(vec![ContentBlock::Text(TextBlock {
                text: "old".into(),
            })]),
            user("more"),
            assistant_with_blocks(vec![ContentBlock::Text(TextBlock {
                text: "new".into(),
            })]),
        ];

        // act
        let result = extractor.extract(&transcript);

        // assert — 정책: *마지막* 만 본다 (직전 assistant 로 거슬러 올라가지 않음).
        assert_eq!(Some("new".to_string()), result);
    }

    #[rstest]
    fn last_assistant_text_extractor_does_not_fall_back_to_earlier_assistant_when_last_is_tool_only(
    ) {
        // arrange — 마지막 assistant 가 tool_call 만, 직전 assistant 에 text 있어도 None.
        let extractor = LastAssistantTextExtractor;
        let transcript = vec![
            assistant_with_blocks(vec![ContentBlock::Text(TextBlock {
                text: "previous".into(),
            })]),
            user("more"),
            assistant_with_blocks(vec![ContentBlock::ToolCall(ToolCallBlock {
                id: ToolCallId("c_1".into()),
                name: "search".into(),
                arguments: "{}".into(),
            })]),
        ];

        // act
        let result = extractor.extract(&transcript);

        // assert — 단순 정책 — *마지막 assistant* 의 text 가 비어있으면 None.
        assert!(result.is_none());
    }
}
