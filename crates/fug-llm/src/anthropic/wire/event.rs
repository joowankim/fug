//! Anthropic Messages API SSE streaming event 모양.
//!
//! 모든 SSE event 는 `"type": "..."` 필드 보유 → `#[serde(tag = "type")]`
//! internally tagged enum 패턴 채용. SSE event → `LlmStreamEvent` 변환은
//! 상위 `stream` 모듈 책임.

use serde::Deserialize;

use super::error::ErrorBody;
use super::request::AssistantContentBlock;

/// SSE stream 의 한 event — internally tagged `"type"` 분기.
///
/// `#[serde(rename_all = "snake_case")]` 로 variant 이름이 자동 매핑
/// (예: `MessageStart` → `"message_start"`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::anthropic) enum MessageEvent {
    MessageStart {
        message: MessageStartPayload,
    },
    ContentBlockStart {
        index: u32,
        content_block: AssistantContentBlock,
    },
    ContentBlockDelta {
        index: u32,
        delta: ContentBlockDelta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: MessageDeltaPayload,
        usage: MessageDeltaUsage,
    },
    MessageStop,
    Ping,
    Error {
        error: ErrorBody,
    },
}

/// `message_start` event 의 `message` 필드 — stream 진입 시 message
/// metadata. content 는 stream 진행 중 채워지므로 *수신 시점엔 보통 빈
/// 배열*.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct MessageStartPayload {
    pub id: String,
    pub role: String,
    #[serde(default)]
    pub content: Vec<AssistantContentBlock>,
    pub model: String,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub stop_sequence: Option<String>,
    pub usage: Usage,
}

/// `content_block_delta` event 의 `delta` 필드 — block 종류별 delta 모양.
///
/// variant 이름은 Anthropic wire format (`text_delta` / `input_json_delta` /
/// `thinking_delta` / `signature_delta`) 의 1:1 매핑 — `Delta` postfix
/// 가 *외부 spec 제약* 이라 `enum_variant_names` lint 허용.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::enum_variant_names)]
pub(in crate::anthropic) enum ContentBlockDelta {
    TextDelta { text: String },
    InputJsonDelta { partial_json: String },
    ThinkingDelta { thinking: String },
    SignatureDelta { signature: String },
}

/// `message_delta` event 의 `delta` — stream 종료 정보.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct MessageDeltaPayload {
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub stop_sequence: Option<String>,
}

/// `message_delta` event 의 `usage` — output_tokens 의 *최종 값*
/// (incremental 아님, stream 종료 시점 total).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct MessageDeltaUsage {
    pub output_tokens: u32,
}

/// `message_start.usage` 또는 일반 usage 필드.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(in crate::anthropic) struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}
