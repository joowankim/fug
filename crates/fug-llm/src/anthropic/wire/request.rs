//! Anthropic Messages API request body 모양 — `POST /v1/messages` 송신.
//!
//! 본 sub-module 은 *wire 모양만* 정의. `LlmRequest` ↔ `MessageRequestBody`
//! 변환은 상위 `request` 모듈 책임.

use serde::{Deserialize, Serialize};

/// `POST /v1/messages` request body — Anthropic Messages API 의 *송신*
/// 모양. `stream = true` 고정 (본 adapter 는 streaming 만 사용).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::anthropic) struct MessageRequestBody {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    pub messages: Vec<RequestMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stop_sequences: Vec<String>,
    pub stream: bool,
}

/// `messages[]` 의 한 entry — role 별 분기.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub(in crate::anthropic) enum RequestMessage {
    User { content: UserContent },
    Assistant { content: Vec<AssistantContentBlock> },
}

/// user message 의 `content` 필드 — string (단일 텍스트) 또는 block 배열
/// (tool_result 포함 시).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub(in crate::anthropic) enum UserContent {
    Text(String),
    Blocks(Vec<UserContentBlock>),
}

/// user message 의 content block — text 또는 tool_result.
///
/// `Text` variant 는 Anthropic spec 완전성 시드 — 본 adapter 가 현재
/// 사용 안 함 (`LlmMessage::User { content: String }` 는 `UserContent::
/// Text` 로 직매핑). 미래 multimodal / mixed user content 진입 시 자연
/// 사용 → `allow(dead_code)` 정합화.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::anthropic) enum UserContentBlock {
    #[allow(dead_code)]
    Text {
        text: String,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(skip_serializing_if = "is_false")]
        is_error: bool,
    },
}

/// assistant message 의 content block — text / thinking / tool_use.
/// `content_block_start` event 의 `content_block` 필드와 *동일 enum 재사용*.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::anthropic) enum AssistantContentBlock {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
}

/// `tools[]` 의 한 entry. `input_schema` 는 raw JSON object (Anthropic
/// 요구). fug 의 `ToolSchema.input_schema: String` 을 `serde_json::Value`
/// 로 parse 후 embed — parse 는 `request` 모듈 책임.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::anthropic) struct ToolSchema {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// `thinking` 필드 — `{"type": "enabled", "budget_tokens": N}` 형식.
/// `ThinkingLevel::Off` 는 `Option::None` 으로 표현 → 필드 부재.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::anthropic) enum ThinkingConfig {
    Enabled { budget_tokens: u32 },
}

// ─── helpers ─────────────────────────────────────────────────────────

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}
