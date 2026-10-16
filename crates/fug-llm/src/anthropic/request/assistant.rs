//! Assistant message / tool_result 변환 helper.
//!
//! - `flush_pending_tool_results`: 연속 `LlmMessage::ToolResult` 를
//!   1 user message (Blocks) 로 묶어 flush.
//! - `to_assistant_block`: `LlmContent` → wire `AssistantContentBlock`
//!   (ToolCall arguments 의 JSON parse 포함).

use fug_types::LlmContent;

use super::super::wire::{AssistantContentBlock, RequestMessage, UserContent, UserContentBlock};
use super::RequestBuildError;

/// pending tool_results 가 있으면 1 user message 로 flush.
pub(super) fn flush_pending_tool_results(
    out: &mut Vec<RequestMessage>,
    pending: &mut Vec<UserContentBlock>,
) {
    if !pending.is_empty() {
        let blocks = std::mem::take(pending);
        out.push(RequestMessage::User {
            content: UserContent::Blocks(blocks),
        });
    }
}

/// `LlmContent` → `AssistantContentBlock` 변환. ToolCall 의 arguments
/// (raw JSON string) 는 `serde_json::Value` 로 parse 후 embed.
///
/// `ReasoningContext` 는 본 task 에서는 무발화 — `Ok(None)` 으로 호출처 drop. F-5
/// 의 *cross-provider swap mismatch 폐기 공통 utility* 에서 흡수 예정.
pub(super) fn to_assistant_block(
    c: LlmContent,
) -> Result<Option<AssistantContentBlock>, RequestBuildError> {
    match c {
        LlmContent::Text { text } => Ok(Some(AssistantContentBlock::Text { text })),
        LlmContent::ReasoningTrace { text, signature } => {
            Ok(Some(AssistantContentBlock::Thinking {
                thinking: text,
                signature,
            }))
        }
        LlmContent::ReasoningContext { .. } => Ok(None),
        LlmContent::ToolCall {
            id,
            name,
            arguments,
        } => {
            let input: serde_json::Value = serde_json::from_str(&arguments).map_err(|e| {
                RequestBuildError::AssistantToolArgsNotJson {
                    tool_name: name.clone(),
                    source: e,
                }
            })?;
            Ok(Some(AssistantContentBlock::ToolUse {
                id: id.0,
                name,
                input,
            }))
        }
    }
}
