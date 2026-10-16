//! Content block 모델 — typed struct per variant.
//!
//! `Vec<ContentBlock>` 으로 `AssistantMessage.content` 가 구성되어
//! interleaving 보존 (예: `[Text, ToolCall, Text, ToolCall]`).

use crate::ids::ToolCallId;
use crate::llm::LlmContent;
use crate::provider::ProviderId;

/// Plain text 컨텐츠 블록.
///
/// # 예시
///
/// ```
/// use fug_types::TextBlock;
///
/// let block = TextBlock { text: "hello".into() };
/// assert_eq!("hello", block.text);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TextBlock {
    pub text: String,
}

/// Reasoning trace 블록 — *user-visible reasoning text* + provider 가 제공하는
/// redaction/integrity 마커 (`signature`).
///
/// Anthropic 의 `thinking` 블록 + OpenAI o-series 의 `summary` 가 이 역할로
/// 매핑. `signature` 가 None 이면 marker 부재 (provider 가 안 보냄).
///
/// # 예시
///
/// ```
/// use fug_types::ReasoningTraceBlock;
///
/// let block = ReasoningTraceBlock { text: "...".into(), signature: None };
/// assert!(block.signature.is_none());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReasoningTraceBlock {
    pub text: String,
    pub signature: Option<String>,
}

/// Reasoning context 블록 — cross-turn reasoning chain 복원용 *opaque
/// restoration token*. `opaque_payload` 는 *provider-specific blob* (Gemini 의
/// `thoughtSignature`, OpenAI 의 `{id, encrypted_content}` JSON 등) — fug-types
/// 는 구조를 모르며, *발화한 provider 의 adapter* 만 해석 가능.
///
/// `provider_tag` mismatch 는 cross-provider model swap 자리에서 *각 adapter
/// 의 request builder* 가 자동 폐기 (FUG-101 design 정합).
///
/// # 예시
///
/// ```
/// use fug_types::{ProviderId, ReasoningContextBlock};
///
/// let block = ReasoningContextBlock {
///     provider_tag: ProviderId::Gemini,
///     opaque_payload: "<thought-signature-blob>".into(),
/// };
/// assert_eq!(ProviderId::Gemini, block.provider_tag);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReasoningContextBlock {
    pub provider_tag: ProviderId,
    pub opaque_payload: String,
}

/// Tool call 요청 블록.
///
/// `arguments` 는 raw JSON string — schema 검증은 kernel typestate 책임.
///
/// # 예시
///
/// ```
/// use fug_types::{ToolCallBlock, ToolCallId};
///
/// let block = ToolCallBlock {
///     id: ToolCallId("call_1".into()),
///     name: "search".into(),
///     arguments: r#"{"q":"rust"}"#.into(),
/// };
/// assert_eq!("search", block.name);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ToolCallBlock {
    pub id: ToolCallId,
    pub name: String,
    pub arguments: String,
}

/// `AssistantMessage` 의 content array 항목 wrapper.
///
/// 3-variant — 새 블록 종류는 provider 표준 변동에 가까워 빈도가 낮음. 추가
/// 시 변환/UI 의 match 분기가 *컴파일러로 강제* 되도록 `#[non_exhaustive]` 는
/// 의도적으로 부착하지 않음.
///
/// # 예시
///
/// ```
/// use fug_types::{ContentBlock, TextBlock};
///
/// let block: ContentBlock = ContentBlock::Text(TextBlock { text: "hi".into() });
/// assert!(matches!(block, ContentBlock::Text(_)));
/// ```
/// FUG-112 — serde 직렬화 형식: *internally tagged + snake_case*. 결과 JSON:
/// `{"type": "text", "text": "..."}` / `{"type": "reasoning_trace", "text": "...",
/// "signature": null}` / `{"type": "reasoning_context", "provider_tag": "Gemini",
/// "opaque_payload": "..."}` / `{"type": "tool_call", "id": "c_1", "name": "...",
/// "arguments": "..."}`. `.type` field 로 외부 도구 (jq / grep) 친화.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "type", rename_all = "snake_case"))]
pub enum ContentBlock {
    Text(TextBlock),
    ReasoningTrace(ReasoningTraceBlock),
    ReasoningContext(ReasoningContextBlock),
    ToolCall(ToolCallBlock),
}

impl ContentBlock {
    /// transcript 의 한 `ContentBlock` 을 *LLM 경계 표현* (`LlmContent`) 으로
    /// 변환 — 1:1 매핑.
    ///
    /// `ContentBlock` 이 `#[non_exhaustive]` 미부착 → 새 variant 추가 시
    /// *컴파일러가 본 match 갱신 강제* (source of truth 단일점).
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::{ContentBlock, LlmContent, TextBlock};
    ///
    /// let block = ContentBlock::Text(TextBlock { text: "hi".into() });
    /// assert_eq!(LlmContent::Text { text: "hi".into() }, block.to_llm_content());
    /// ```
    pub fn to_llm_content(&self) -> LlmContent {
        match self {
            ContentBlock::Text(t) => LlmContent::Text {
                text: t.text.clone(),
            },
            ContentBlock::ReasoningTrace(t) => LlmContent::ReasoningTrace {
                text: t.text.clone(),
                signature: t.signature.clone(),
            },
            ContentBlock::ReasoningContext(c) => LlmContent::ReasoningContext {
                provider_tag: c.provider_tag,
                opaque_payload: c.opaque_payload.clone(),
            },
            ContentBlock::ToolCall(tc) => LlmContent::ToolCall {
                id: tc.id.clone(),
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;

    #[fixture]
    fn sample_text_block() -> TextBlock {
        TextBlock { text: "x".into() }
    }

    #[fixture]
    fn sample_tool_call_id() -> ToolCallId {
        ToolCallId("c_1".into())
    }

    #[fixture]
    fn sample_tool_call_block(sample_tool_call_id: ToolCallId) -> ToolCallBlock {
        ToolCallBlock {
            id: sample_tool_call_id,
            name: "f".into(),
            arguments: "{}".into(),
        }
    }

    #[rstest]
    fn content_block_text_wraps_text_block_payload(sample_text_block: TextBlock) {
        // arrange
        let expected = sample_text_block.clone();

        // act
        let block = ContentBlock::Text(sample_text_block);

        // assert
        match block {
            ContentBlock::Text(actual) => assert_eq!(expected, actual),
            _ => panic!("expected Text variant"),
        }
    }

    #[rstest]
    fn tool_call_block_full_equality_through_clone(sample_tool_call_block: ToolCallBlock) {
        // arrange
        let expected = sample_tool_call_block.clone();

        // act
        let actual = sample_tool_call_block;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn vec_of_blocks_preserves_interleaving_order(
        sample_text_block: TextBlock,
        sample_tool_call_block: ToolCallBlock,
    ) {
        // arrange
        let text = ContentBlock::Text(sample_text_block);
        let tool_call = ContentBlock::ToolCall(sample_tool_call_block);
        let expected = vec![text.clone(), tool_call.clone(), text.clone()];

        // act
        let actual = vec![text.clone(), tool_call, text];

        // assert — full sequence equality
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn to_llm_content_text_maps_to_llm_text() {
        // arrange
        let block = ContentBlock::Text(TextBlock { text: "hi".into() });

        // act
        let actual = block.to_llm_content();

        // assert
        assert_eq!(LlmContent::Text { text: "hi".into() }, actual);
    }

    #[rstest]
    fn to_llm_content_reasoning_trace_carries_signature() {
        // arrange
        let block = ContentBlock::ReasoningTrace(ReasoningTraceBlock {
            text: "ponder".into(),
            signature: Some("sig".into()),
        });

        // act
        let actual = block.to_llm_content();

        // assert
        assert_eq!(
            LlmContent::ReasoningTrace {
                text: "ponder".into(),
                signature: Some("sig".into()),
            },
            actual,
        );
    }

    #[rstest]
    fn to_llm_content_reasoning_context_carries_provider_tag_and_payload() {
        // arrange
        let block = ContentBlock::ReasoningContext(ReasoningContextBlock {
            provider_tag: ProviderId::Gemini,
            opaque_payload: "<sig-blob>".into(),
        });

        // act
        let actual = block.to_llm_content();

        // assert
        assert_eq!(
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Gemini,
                opaque_payload: "<sig-blob>".into(),
            },
            actual,
        );
    }

    #[rstest]
    fn to_llm_content_tool_call_maps_all_fields(sample_tool_call_block: ToolCallBlock) {
        // arrange — sample_tool_call_block: id=c_1, name=f, arguments={}
        let block = ContentBlock::ToolCall(sample_tool_call_block);

        // act
        let actual = block.to_llm_content();

        // assert
        assert_eq!(
            LlmContent::ToolCall {
                id: ToolCallId("c_1".into()),
                name: "f".into(),
                arguments: "{}".into(),
            },
            actual,
        );
    }
}
