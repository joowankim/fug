//! `LlmClient` port + streaming chunk + 에러 분류.
//!
//! `LlmRequest` (fug-types) 를 *받기만* 하고 (I8: 외부 생성 경로 단일화 유지),
//! `BoxStream<'a, Result<LlmStreamEvent, LlmError>>` 를 반환한다.
//!
//! `LlmStreamEvent` 는 *최소 시드* — ζ-4 prototype 작성 중 실 필요 variant 가
//! 추가됨 (`#[non_exhaustive]` 라 nondisruptive).

use async_trait::async_trait;
use fug_types::{LlmRequest, LlmStopReason, MessageId, ProviderId, ToolCallId, Usage};
use futures::stream::BoxStream;
use tokio_util::sync::CancellationToken;

/// LLM provider 를 추상화한 port.
///
/// kernel 은 본 trait 만 알고, 어떤 어댑터 (AnthropicAdapter / OpenAiAdapter /
/// MockLlm) 가 꽂혔는지 모른다 — port/adapter 패턴 (ground-truth § 4).
///
/// # Required practices
///
/// - `LlmRequest` 를 *받기만* 한다 — 내부에서 `LlmRequest::new(...)` 호출 또는
///   필드 reassign 으로 *재구성하지 않는다* (I8: 외부 생성 경로 단일화 유지).
///   구현체는 *제공된 req 그대로* provider API 로 변환.
/// - `cancel.cancelled()` 를 stream 내부에서 select — abort 시 즉시 종료
///   (또는 다음 chunk 직후).
/// - hang 가능성 0 — provider HTTP timeout 을 *반드시* 설정. `KernelConfig::
///   llm_deadline` 은 *바깥 select* 에서 잡지만, 이중 안전망으로 adapter 도.
///
/// # 예시 (mock adapter — 시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use async_trait::async_trait;
/// use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
/// use fug_types::LlmRequest;
/// use futures::stream::{self, BoxStream};
/// use tokio_util::sync::CancellationToken;
///
/// struct MockLlm;
///
/// #[async_trait]
/// impl LlmClient for MockLlm {
///     async fn stream<'a>(
///         &'a self,
///         _req: LlmRequest,
///         _cancel: &'a CancellationToken,
///     ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
///         Box::pin(stream::empty())
///     }
/// }
/// ```
#[async_trait]
pub trait LlmClient: Send + Sync {
    /// `LlmRequest` 를 받아 streaming chunk 를 `BoxStream` 으로 반환.
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>>;
}

/// LLM stream 의 한 chunk.
///
/// `#[non_exhaustive]` — 후속 provider-shape variant (`ContentBlockStart` 등)
/// 추가가 외부 crate 비파괴.
///
/// # 시드 variant
///
/// - `MessageStart`: provider 가 message id 를 보고. stream 의 *첫* 이벤트.
///   Anthropic 의 `message_start`, OpenAI 의 첫 chunk 와 정합.
/// - `Chunk`: 텍스트 누적 delta.
/// - `ToolCallChunk`: tool call 의 부분 streaming (Anthropic 등은 name 과 args
///   가 따로 stream 되는 경우 있음).
/// - `ReasoningTraceChunk`: *user-visible reasoning trace* 의 부분 streaming —
///   text delta 와 signature delta 가 별도 SSE event 로 도착 (Anthropic 의
///   `thinking_delta` / `signature_delta`). 호출측 `stream_assistant` 가
///   `ContentBlock::ReasoningTrace` 에 누적.
/// - `ReasoningContextChunk`: *cross-turn reasoning chain 복원용 opaque token*
///   의 whole-arrival emit — Gemini 의 `thoughtSignature`, OpenAI 의 reasoning
///   item 의 `encrypted_content` 같은 provider-specific blob 이 *한 번에* 도착.
///   호출측 `stream_assistant` 가 `ContentBlock::ReasoningContext` 로 별도
///   block push (직전 Text/ToolCall block 종료 신호).
/// - `Done`: stream 종료 + stop_reason / usage.
///
/// # 예시
///
/// ```
/// use fug_kernel::LlmStreamEvent;
/// use fug_types::MessageId;
///
/// let event = LlmStreamEvent::MessageStart { id: MessageId("m_1".into()) };
/// assert!(matches!(event, LlmStreamEvent::MessageStart { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LlmStreamEvent {
    /// stream 시작 — provider 가 message id 를 보고. 첫 이벤트로 가정.
    MessageStart {
        /// provider 가 발급한 message id.
        id: MessageId,
    },
    /// 텍스트 누적 delta.
    Chunk {
        /// 직전 누적과의 *추가* 텍스트.
        delta: String,
    },
    /// tool call 의 부분 streaming.
    ToolCallChunk {
        /// 어떤 tool_use_id 의 chunk 인지.
        id: ToolCallId,
        /// name 의 추가 chunk (있으면).
        name_delta: Option<String>,
        /// args 의 추가 chunk (있으면).
        args_delta: Option<String>,
    },
    /// *user-visible reasoning trace* 의 부분 streaming — text 와 signature 가
    /// 별도 chunk 로 도착할 수 있음. delta 만 단독, signature_delta 만 단독,
    /// 또는 둘 다 동시 도착 가능 — handler 가 같은
    /// `ContentBlock::ReasoningTrace` 에 각각 누적.
    ReasoningTraceChunk {
        /// reasoning text 본문의 추가 chunk (signature only 이벤트면 `""`).
        delta: String,
        /// provider 가 발행한 redaction/integrity signature 의 추가 chunk (있으면).
        signature_delta: Option<String>,
    },
    /// *cross-turn reasoning chain 복원용 opaque restoration token* 의
    /// whole-arrival emit. ReasoningTraceChunk 의 *부분 streaming* 과 달리
    /// 한 번에 완성된 payload 가 도착 (Gemini 의 `thoughtSignature` whole-arrival
    /// 패턴, OpenAI 의 reasoning item 등). handler 가 `ContentBlock::
    /// ReasoningContext` 로 별도 block push — 직전 Text/ToolCall block 의 *암묵
    /// 종료 신호* 로 작동 (다음 텍스트는 자연스럽게 새 Text block 으로 시작).
    ReasoningContextChunk {
        /// 발화 provider — cross-provider model swap 시 mismatch 검출 키.
        provider_tag: ProviderId,
        /// provider-specific blob — fug-types 는 구조를 모르며 *발화한 adapter*
        /// 만 해석 가능 (Gemini → raw signature, OpenAI → `{id, encrypted_content}` JSON).
        opaque_payload: String,
    },
    /// stream 종료 — provider 가 보고한 stop reason + usage.
    Done {
        /// LLM provider 가 보고한 stop reason.
        stop_reason: LlmStopReason,
        /// 토큰 사용량 (있으면).
        usage: Option<Usage>,
    },
}

/// LLM 호출 에러.
///
/// `#[non_exhaustive]` — 후속 시드 추가 (Rate limit / Auth / InvalidRequest 등)
/// 가 비파괴.
///
/// # 예시
///
/// ```
/// use fug_kernel::LlmError;
///
/// let err = LlmError::Aborted;
/// assert!(matches!(err, LlmError::Aborted));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LlmError {
    /// 전송/네트워크/직렬화 등 transport-level 에러.
    Transport {
        /// provider/error msg.
        msg: String,
    },
    /// abort 신호로 종료.
    Aborted,
}

#[cfg(test)]
mod tests {
    use futures::stream::{self, StreamExt};
    use rstest::rstest;

    use super::*;

    struct MockLlm;

    #[async_trait]
    impl LlmClient for MockLlm {
        async fn stream<'a>(
            &'a self,
            _req: LlmRequest,
            _cancel: &'a CancellationToken,
        ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
            Box::pin(stream::iter(vec![
                Ok(LlmStreamEvent::MessageStart {
                    id: fug_types::MessageId("m_mock".into()),
                }),
                Ok(LlmStreamEvent::Chunk {
                    delta: "hi".into(),
                }),
                Ok(LlmStreamEvent::Done {
                    stop_reason: LlmStopReason::EndTurn,
                    usage: None,
                }),
            ]))
        }
    }

    #[rstest]
    fn llm_stream_event_chunk_full_equality() {
        // arrange
        let expected = LlmStreamEvent::Chunk {
            delta: "x".into(),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_stream_event_tool_call_chunk_full_equality() {
        // arrange
        let expected = LlmStreamEvent::ToolCallChunk {
            id: ToolCallId("c1".into()),
            name_delta: Some("se".into()),
            args_delta: None,
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_stream_event_reasoning_trace_chunk_full_equality() {
        // Anthropic 의 `thinking_delta` / `signature_delta` SSE 를 흘리기 위한
        // variant. Clone/Eq round-trip.
        // arrange
        let expected = LlmStreamEvent::ReasoningTraceChunk {
            delta: "consider".into(),
            signature_delta: Some("sig-part".into()),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_stream_event_reasoning_context_chunk_full_equality() {
        // Gemini 의 thoughtSignature whole-arrival 패턴 시드. Clone/Eq round-trip.
        // arrange
        let expected = LlmStreamEvent::ReasoningContextChunk {
            provider_tag: ProviderId::Gemini,
            opaque_payload: "<sig-blob>".into(),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_stream_event_reasoning_trace_chunk_signature_only_round_trip() {
        // signature_delta 만 단독 도착하는 케이스 (Anthropic 의
        // `signature_delta` event) — delta 는 빈 문자열.
        // arrange
        let expected = LlmStreamEvent::ReasoningTraceChunk {
            delta: String::new(),
            signature_delta: Some("only-sig".into()),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_error_aborted_full_equality() {
        // arrange
        let original = LlmError::Aborted;

        // act
        let cloned = original.clone();

        // assert
        assert_eq!(original, cloned);
    }

    #[tokio::test]
    async fn mock_llm_yields_message_start_then_chunk_then_done() {
        // arrange
        let llm = MockLlm;
        let cancel = CancellationToken::new();
        let req = LlmRequest::new("model");

        // act
        let mut stream = llm.stream(req, &cancel).await;
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.expect("no error"));
        }

        // assert — provider 의 첫 이벤트는 MessageStart, 이후 content chunks, 끝에 Done.
        assert_eq!(3, events.len());
        assert!(matches!(events[0], LlmStreamEvent::MessageStart { .. }));
        assert!(matches!(events[1], LlmStreamEvent::Chunk { .. }));
        assert!(matches!(events[2], LlmStreamEvent::Done { .. }));
    }

    #[rstest]
    fn llm_stream_event_message_start_full_equality() {
        // arrange
        let expected = LlmStreamEvent::MessageStart {
            id: fug_types::MessageId("m_42".into()),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }
}
