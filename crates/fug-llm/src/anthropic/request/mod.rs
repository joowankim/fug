//! `LlmRequest` → `wire::MessageRequestBody` 변환 (순수 함수).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 모든 실패 (system
//! 위치 오류 / JSON parse 실패) 를 `RequestBuildError` 데이터화. 호출
//! 측 (`client`) 이 `LlmError::Transport { msg: err.to_string() }` 으로
//! wrap.
//!
//! # 변환 규칙 요약
//!
//! - `LlmRequest.system_prompt` + leading `LlmMessage::System` 들 →
//!   wire `system` 으로 `"\n\n"` join (둘 다 있어도 정합).
//! - 중간/끝의 `LlmMessage::System` → `Err(SystemMessageNotAtStart)`.
//! - 연속 `LlmMessage::ToolResult` 는 1 user message 안 N tool_result
//!   block 으로 그룹화 (Anthropic 권장 패턴).
//! - `LlmContent::ToolCall.arguments: String` → `serde_json::Value` parse.
//!   parse 실패 시 `Err(AssistantToolArgsNotJson)`.
//! - `ToolSchema.input_schema: String` → `serde_json::Value` parse.
//!   parse 실패 시 `Err(ToolSchemaNotJson)`.
//! - `ThinkingLevel::Off` → `None`, `Standard` → adapter default budget
//!   (`STANDARD_BUDGET_TOKENS`), `Extended { budget_tokens }` → 그대로.

use fug_types::{LlmMessage, LlmRequest, ThinkingLevel};
use thiserror::Error;

use super::wire::{
    AssistantContentBlock, MessageRequestBody, RequestMessage, ThinkingConfig, UserContent,
    UserContentBlock,
};

mod assistant;
mod tools;

use assistant::{flush_pending_tool_results, to_assistant_block};
use tools::to_wire_tool;

/// `ThinkingLevel::Standard` 의 Anthropic 매핑 budget — Anthropic API
/// 가 thinking 활성 시 `budget_tokens` 필수. fug 의 `Standard` 는
/// "enabled with adapter default budget" 으로 해석.
const STANDARD_BUDGET_TOKENS: u32 = 1024;

/// `LlmRequest` 변환 단계의 실패.
///
/// `LlmError::Transport { msg }` 1 variant 로 직렬화 — 본 enum 의
/// `Display` 가 msg 본문.
#[derive(Debug, Error)]
#[non_exhaustive]
pub(super) enum RequestBuildError {
    /// `LlmMessage::System` 이 *leading 외 위치* 에서 발견됨. Anthropic
    /// API 는 system message 를 top-level `system` parameter 로만 받음.
    #[error("Anthropic: LlmMessage::System must be at the start of messages")]
    SystemMessageNotAtStart,

    /// `ToolSchema.input_schema` raw JSON string parse 실패.
    #[error("tool schema not JSON for tool {tool_name}: {source}")]
    ToolSchemaNotJson {
        tool_name: String,
        #[source]
        source: serde_json::Error,
    },

    /// `LlmContent::ToolCall.arguments` raw JSON string parse 실패.
    #[error("assistant tool_call arguments not JSON for tool {tool_name}: {source}")]
    AssistantToolArgsNotJson {
        tool_name: String,
        #[source]
        source: serde_json::Error,
    },
}

/// `LlmRequest` → Anthropic `MessageRequestBody` 변환.
pub(super) fn build(req: LlmRequest) -> Result<MessageRequestBody, RequestBuildError> {
    let LlmRequest {
        model,
        system_prompt,
        messages,
        tools,
        stop_sequences,
        max_tokens,
        temperature,
        thinking,
        ..
    } = req;

    // system_prompt 가 맨 앞에 오고, leading System 들이 그 뒤에 join.
    let mut system_parts: Vec<String> = system_prompt.into_iter().collect();
    let mut wire_messages: Vec<RequestMessage> = Vec::new();
    let mut pending_tool_results: Vec<UserContentBlock> = Vec::new();
    let mut seen_non_system = false;

    for msg in messages {
        match msg {
            LlmMessage::System { content } => {
                if seen_non_system {
                    return Err(RequestBuildError::SystemMessageNotAtStart);
                }
                system_parts.push(content);
            }
            LlmMessage::ToolResult(tr) => {
                seen_non_system = true;
                pending_tool_results.push(UserContentBlock::ToolResult {
                    tool_use_id: tr.call_id.0,
                    content: tr.details,
                    is_error: tr.is_error,
                });
            }
            LlmMessage::User { content } => {
                seen_non_system = true;
                flush_pending_tool_results(&mut wire_messages, &mut pending_tool_results);
                wire_messages.push(RequestMessage::User {
                    content: UserContent::Text(content),
                });
            }
            // FUG-105 — UserMultimodal 은 *provider-tagged opaque blob* entry
            // path. M1 자리 OpenAI Responses 만 자기 tag 디코드 → wire 동봉.
            // Anthropic adapter 는 자기 멀티모달 path 부재 (별 task) → 무조건
            // drop. 후속 Anthropic multimodal 지원 시 본 분기를 *provider_tag ==
            // Anthropic 일 때 wire 변환* 으로 확장 (같은 variant 재활용).
            LlmMessage::UserMultimodal { .. } => {
                seen_non_system = true;
                flush_pending_tool_results(&mut wire_messages, &mut pending_tool_results);
            }
            LlmMessage::Assistant { content } => {
                seen_non_system = true;
                flush_pending_tool_results(&mut wire_messages, &mut pending_tool_results);
                let mut blocks: Vec<AssistantContentBlock> = Vec::with_capacity(content.len());
                for c in content {
                    // to_assistant_block 의 None = ReasoningContext (본 task
                    // FUG-109 에서는 무발화 — F-5 의 cross-provider mismatch 폐기
                    // 공통 utility 에서 흡수 예정).
                    if let Some(b) = to_assistant_block(c)? {
                        blocks.push(b);
                    }
                }
                wire_messages.push(RequestMessage::Assistant { content: blocks });
            }
        }
    }
    // 마지막에 남은 tool_results 도 flush.
    flush_pending_tool_results(&mut wire_messages, &mut pending_tool_results);

    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };

    let wire_tools = tools
        .into_iter()
        .map(to_wire_tool)
        .collect::<Result<Vec<_>, _>>()?;

    let thinking_cfg = match thinking {
        ThinkingLevel::Off => None,
        ThinkingLevel::Standard => Some(ThinkingConfig::Enabled {
            budget_tokens: STANDARD_BUDGET_TOKENS,
        }),
        ThinkingLevel::Extended { budget_tokens } => {
            Some(ThinkingConfig::Enabled { budget_tokens })
        }
        // `ThinkingLevel` 가 `#[non_exhaustive]` — 미래 variant 추가 시
        // adapter 가 함께 갱신될 때까지 보수적 default (thinking 비활성).
        _ => None,
    };

    Ok(MessageRequestBody {
        model,
        system,
        messages: wire_messages,
        tools: wire_tools,
        thinking: thinking_cfg,
        max_tokens,
        temperature,
        stop_sequences,
        stream: true,
    })
}

#[cfg(test)]
mod tests;
