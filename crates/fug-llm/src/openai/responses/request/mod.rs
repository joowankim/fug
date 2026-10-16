//! `LlmRequest` → `wire::CreateResponseRequest` 변환 (순수 함수).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 실패 (tool schema parse 등)
//! 를 `RequestBuildError` 데이터화.
//!
//! # 책임 분리 (FUG-118)
//!
//! - `build()` (본 모듈) — 변환 entrypoint. 4 책임 sub-module 의 함수를 조합.
//! - [`assistant`] — Assistant 변환 + reasoning round-trip (`push_assistant_items`
//!   + `decode_reasoning_context_payload` + `flush_text_parts`).
//! - [`tools`] — ToolSchema 변환 + `RequestBuildError::ToolSchemaNotJson`.
//! - [`capability`] — FUG-104 모델 family heuristic (`is_reasoning_capable_model`).
//!
//! # 변환 규칙 요약
//!
//! - `LlmRequest.model` → wire `model` 그대로.
//! - `LlmRequest.system_prompt` → 첫 `InputItem::Message { role: "system" }`.
//! - `LlmMessage::System` → `InputItem::Message { role: "system" }`.
//! - `LlmMessage::User` → `InputItem::Message { role: "user" }`.
//! - `LlmMessage::UserMultimodal { OpenAI, opaque_payload }` (FUG-105) →
//!   `opaque_payload` JSON 디코드 후 `InputItem::Message { role: "user", content:
//!   Parts(Vec<ContentPart>) }`. 다른 `provider_tag` 는 silent drop + warning.
//!   JSON parse 실패 → `Err(UserMultimodalPayloadNotJson)`.
//! - `LlmMessage::Assistant` →
//!   - `LlmContent::Text` → output_text part 가 묶인 `InputItem::Message
//!     { role: "assistant" }`.
//!   - `LlmContent::ToolCall` → `InputItem::FunctionCall` (call_id =
//!     ToolCallId.0).
//!   - `LlmContent::ReasoningTrace` → drop silently (OpenAI 가 summary 를 input
//!     으로 받지 않음).
//!   - `LlmContent::ReasoningContext { OpenAI, opaque_payload }` (FUG-111) →
//!     `opaque_payload` JSON 디코드 후 `InputItem::Reasoning { id, summary: [],
//!     encrypted_content }` 으로 *직전 위치* 에 push. provider_tag mismatch
//!     (Gemini 등) 또는 JSON 디코드 실패 → silent drop.
//! - `LlmMessage::ToolResult` → `InputItem::FunctionCallOutput`.
//! - `LlmRequest.tools` → wire `tools` (`Tool::Function`). `input_schema`
//!   parse 실패 → `Err(ToolSchemaNotJson)`.
//! - `include` 에 `["reasoning.encrypted_content"]` 자동 동봉 (stateless
//!   multi-turn 필수) — 단 GPT family 모델은 omit (FUG-104).
//! - `store: false` (M1 stateless).
//! - `stream: true` (fug-kernel 의 LlmClient::stream 정합).

mod assistant;
mod capability;
mod tools;

#[cfg(test)]
mod tests;

use fug_types::{LlmMessage, LlmRequest, ProviderId};
use thiserror::Error;

use crate::openai::responses::wire::{
    ContentPart, CreateResponseRequest, InputItem, MessageContent,
};
use crate::reasoning::filter_reasoning_context_for;

// 외부 path (`crate::openai::responses::request::*`) 보존을 위한 re-export.
// 4 책임 sub-module 로 분리한 후에도 외부 호출처 (tests, client.rs 등) 에서는
// 동일 path 로 접근.
pub(super) use assistant::push_assistant_items;
pub(super) use capability::is_reasoning_capable_model;
pub(super) use tools::build_tools;

/// `build()` 의 결과 — wire body + URL 에 사용할 model (URL 별도 아니라
/// header / body 동일하게 model 사용) + warnings.
///
/// `warnings` 는 schema 호환 fallback (향후 task) 의 누적 통로.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BuiltRequest {
    pub model: String,
    pub body: CreateResponseRequest,
    pub warnings: Vec<String>,
}

/// `LlmRequest` 변환 단계의 *하드* 실패.
#[derive(Debug, Error)]
#[non_exhaustive]
pub(super) enum RequestBuildError {
    /// `ToolSchema.input_schema` raw JSON string parse 실패.
    #[error("tool schema not JSON for tool {tool_name}: {source}")]
    ToolSchemaNotJson {
        tool_name: String,
        #[source]
        source: serde_json::Error,
    },
    /// FUG-105 — `LlmMessage::UserMultimodal.opaque_payload` raw JSON string 의
    /// `Vec<ContentPart>` parse 실패. 사용자 (driver) 발화 입력의 형식 실수 →
    /// hard error (silent drop 보다 친절).
    #[error("user multimodal opaque_payload not JSON: {source}")]
    UserMultimodalPayloadNotJson {
        #[source]
        source: serde_json::Error,
    },
}

/// `LlmRequest` → OpenAI Responses API wire body + model + warnings.
///
/// FUG-111 — 옛 `build_with_reasoning(req, last_reasoning_items)` + client store
/// 흐름은 폐기. 대신 `LlmContent::ReasoningContext { OpenAI, opaque_payload }`
/// 가 *messages 안에 직접 동봉되어 도착* → `push_assistant_items` 안에서
/// `opaque_payload` JSON 디코드 후 `InputItem::Reasoning { id, summary: [],
/// encrypted_content }` 으로 *직전 위치* 에 push (transcript = source of truth).
pub(super) fn build(req: LlmRequest) -> Result<BuiltRequest, RequestBuildError> {
    let LlmRequest {
        model,
        system_prompt,
        messages,
        tools,
        max_tokens,
        temperature,
        ..
    } = req;

    let mut input: Vec<InputItem> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // system_prompt 는 첫 system message.
    if let Some(sys) = system_prompt {
        input.push(InputItem::Message {
            role: "system".into(),
            content: MessageContent::Text(sys),
        });
    }

    for msg in messages.into_iter() {
        match msg {
            LlmMessage::System { content } => {
                input.push(InputItem::Message {
                    role: "system".into(),
                    content: MessageContent::Text(content),
                });
            }
            LlmMessage::User { content } => {
                input.push(InputItem::Message {
                    role: "user".into(),
                    content: MessageContent::Text(content),
                });
            }
            // FUG-105 — provider-tagged opaque blob entry path. 자기 (OpenAI)
            // tag 만 wire `Vec<ContentPart>` 로 디코드 후 `Parts(...)` 동봉.
            // 다른 provider_tag 는 cross-provider swap 자리 자동 drop + warning.
            LlmMessage::UserMultimodal {
                provider_tag,
                opaque_payload,
            } => {
                if provider_tag != ProviderId::OpenAI {
                    warnings.push(format!(
                        "openai: user multimodal from {provider_tag:?} dropped"
                    ));
                    continue;
                }
                let parts: Vec<ContentPart> = serde_json::from_str(&opaque_payload)
                    .map_err(|source| RequestBuildError::UserMultimodalPayloadNotJson { source })?;
                input.push(InputItem::Message {
                    role: "user".into(),
                    content: MessageContent::Parts(parts),
                });
            }
            LlmMessage::Assistant { content } => {
                // FUG-113 — cross-provider swap mismatch (Gemini/Anthropic
                // ReasoningContext 등) 는 본 filter 가 consume 단계에서 drop.
                push_assistant_items(
                    &mut input,
                    filter_reasoning_context_for(content.into_iter(), ProviderId::OpenAI),
                );
            }
            LlmMessage::ToolResult(tr) => {
                input.push(InputItem::FunctionCallOutput {
                    call_id: tr.call_id.0,
                    output: tr.details,
                });
            }
        }
    }

    let wire_tools = build_tools(tools)?;

    let _ = (max_tokens, temperature); // 후속 step 에서 사용 — wire 로 매핑.

    // FUG-104 — `include: ["reasoning.encrypted_content"]` 는 reasoning-capable
    // 모델에서만 허용. GPT family (`gpt-` / `chatgpt-` prefix) 가 본 field 를
    // 받으면 OpenAI 가 HTTP 400 "Encrypted content is not supported with this
    // model" 반환. 모델 ID prefix heuristic 으로 분기 — 알 수 없는 prefix 는
    // 보수적 reasoning-capable default (FUG-102 동작 정합).
    let include = if is_reasoning_capable_model(&model) {
        vec!["reasoning.encrypted_content".into()]
    } else {
        Vec::new()
    };

    Ok(BuiltRequest {
        model: model.clone(),
        body: CreateResponseRequest {
            model,
            input,
            tools: wire_tools,
            reasoning: None,
            include,
            stream: Some(true),
            store: Some(false),
            max_output_tokens: max_tokens,
            temperature,
            top_p: None,
            parallel_tool_calls: None,
            tool_choice: None,
        },
        warnings,
    })
}
