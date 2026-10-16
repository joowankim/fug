//! `LlmRequest` → `wire::GenerateContentRequest` 변환 (순수 함수).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 실패 (system 위치 오류 /
//! JSON parse 실패) 를 `RequestBuildError` 데이터화. *schema 호환 부적합*
//! 은 hard error 아닌 *그 tool 만 skip + warning 누적* (D9, FUG-54/65
//! 의 warn-and-skip 패턴 정합).
//!
//! # 변환 규칙 요약 (anthropic 패턴 정합 + Gemini 차이)
//!
//! - `LlmRequest.model` → URL path 로 이동. body 부재 → `BuiltRequest.model`
//!   로 분리 반환.
//! - `LlmRequest.system_prompt` + leading `LlmMessage::System` → wire
//!   `systemInstruction: Content { role: None, parts: [Text] }` 으로
//!   `"\n\n"` join.
//! - 중간/끝의 `LlmMessage::System` → `Err(SystemMessageNotAtStart)`.
//! - `LlmMessage::User` → `Content { role: "user", parts: [Text] }`.
//! - `LlmMessage::Assistant` → `Content { role: "model", parts: [...] }`
//!   (Gemini 는 "assistant" 대신 "model").
//! - `LlmMessage::ToolResult` → user role + `Part::FunctionResponse`. 연속
//!   ToolResult 는 1 user Content 의 N parts 로 그룹화 (anthropic 패턴 정합).
//!   `name` 필드는 직전 Assistant 의 `FunctionCall.name` 에서 `id` 매칭으로
//!   복원 (fug-types `LlmMessage::ToolResult` 는 name 보유 안 함).
//! - `LlmContent::ToolCall.arguments: String` → `Value` parse. parse 실패
//!   → `Err(AssistantToolArgsNotJson)`.
//! - `LlmContent::ReasoningTrace` → *drop silently*. Gemini API 는 thinking
//!   part 회신 경로가 부재 (M1 minimal 결정 D8).
//! - `ToolSchema.input_schema: String` → `Value` parse. parse 실패 →
//!   `Err(ToolSchemaNotJson)`. parse 성공 후 `check_schema_compat` —
//!   `$ref` 포함 시 그 tool 만 skip + warning 누적 (D9).
//! - `tools` → 1 wrapper `Tool { functionDeclarations: [...] }`. 모든 tool
//!   이 skip 되면 wire tools 빈 Vec (필드 부재).
//! - `max_tokens` / `temperature` / `stop_sequences` 중 하나라도 set 시
//!   `generation_config: Some(...)`. 모두 default 면 `None`.
//! - `thinking` 필드 자체 (LlmRequest 수준) → 무시 (Gemini API 가 thinking
//!   on/off 를 client 가 제어 안 함 — model id 가 결정).
//!
//! # 서브모듈 책임 분리
//!
//! - [`schema`] — schemars 출력 sanitize + 호환성 검사 (`$ref` 등).
//! - [`assistant`] — User/Assistant/ToolResult 메시지 → wire `Content` 변환.
//! - [`tools`] — `ToolSchema` 시퀀스 → wire `Tool` 변환 (warn-and-skip).
//! - [`config`] — system_instruction / generation_config / thinking_config /
//!   functionResponse payload 합성.

use fug_types::LlmRequest;
use thiserror::Error;

use super::wire::GenerateContentRequest;

mod assistant;
mod config;
mod schema;
mod tools;

#[cfg(test)]
mod tests;

/// `build()` 의 결과 — wire body + URL path 에 들어갈 model + warnings.
///
/// `warnings` 는 setup 단계 stderr 출력 대상 — schema 호환 fallback (D9)
/// 의 *그 tool 만 skip + warn* 패턴. 호출측 (`client`) 이 print 책임.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BuiltRequest {
    pub model: String,
    pub body: GenerateContentRequest,
    pub warnings: Vec<String>,
}

/// `LlmRequest` 변환 단계의 *하드* 실패. schema 호환 부적합은 본 enum 에
/// 없음 — `BuiltRequest.warnings` 로 흘러감.
#[derive(Debug, Error)]
#[non_exhaustive]
pub(super) enum RequestBuildError {
    /// `LlmMessage::System` 이 *leading 외 위치* 에서 발견됨. Gemini
    /// `systemInstruction` 은 top-level 한 곳만 허용.
    #[error("Gemini: LlmMessage::System must be at the start of messages")]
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

/// `LlmRequest` → Gemini wire body + model + warnings.
///
/// 4 단계 outline:
/// 1. [`assistant::walk_messages`] — system extract + role mapping + ToolResult
///    그룹화.
/// 2. [`config::to_system_instruction`] — system parts join.
/// 3. [`tools::build_wire_tools`] — schema 호환 fallback (D9) 의 warning 누적.
/// 4. [`config::build_generation_config`] — max_tokens / temperature /
///    stop_sequences 중 하나라도 set 시 Some.
///
/// FUG-110 — 옛 `build_with_signatures(req, last_signatures)` + reverse-position
/// 매핑은 폐기. 대신 `LlmContent::ReasoningContext { Gemini, opaque_payload }`
/// 가 *messages 안에 직접 동봉되어 도착* → `to_assistant_parts` 의 peek-ahead
/// 알고리즘이 직전 Text/FunctionCall part 의 thought_signature 필드에 매핑.
/// transcript 가 source of truth.
pub(super) fn build(req: LlmRequest) -> Result<BuiltRequest, RequestBuildError> {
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

    let (system_parts, contents) = assistant::walk_messages(messages, system_prompt)?;
    let mut warnings: Vec<String> = Vec::new();
    let wire_tools = tools::build_wire_tools(tools, &mut warnings)?;
    let thinking_config = config::thinking_to_wire(thinking);

    Ok(BuiltRequest {
        model,
        body: GenerateContentRequest {
            contents,
            system_instruction: config::to_system_instruction(system_parts),
            tools: wire_tools,
            generation_config: config::build_generation_config(
                max_tokens,
                temperature,
                stop_sequences,
                thinking_config,
            ),
        },
        warnings,
    })
}
