//! Request body 모양 — `GenerateContentRequest` 와 그 안 nested 구조
//! (`Content` / `Part` / `FunctionCall` / `FunctionResponse` / `Tool` /
//! `FunctionDeclaration`).
//!
//! 모듈 doc-comment / 호환성 / FUG 결정의 배경은 부모 `wire` 모듈 참조.

use serde::{Deserialize, Serialize};

use super::config::GenerationConfig;

// ─── Request body ────────────────────────────────────────────────────

/// `POST .../streamGenerateContent?alt=sse` request body — Gemini
/// `generateContent` API 의 *송신* 모양.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::gemini) struct GenerateContentRequest {
    pub contents: Vec<Content>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "systemInstruction")]
    pub system_instruction: Option<Content>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "generationConfig")]
    pub generation_config: Option<GenerationConfig>,
}

/// `contents[]` / `systemInstruction` 의 한 entry. role 은 "user" 또는
/// "model" — Gemini 는 anthropic 의 "assistant" 대신 "model" 이라 명함.
/// tool_result 메시지는 role="user" + functionResponse part 로 회신
/// (별도 role 없음).
///
/// FUG-94 — `parts` 가 `#[serde(default)]` 이라 *부재 chunk* (예: stream 첫
/// chunk 의 role-only content, safety 차단으로 내용 없는 final chunk 등) 도
/// parse 성공 (빈 Vec). 송신 시에는 *항상 parts field 포함* — `Vec::new()`
/// 도 직렬화. wire 모듈 doc-comment 의 *호환성 ↑ silent ignore* 방침 정합.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(in crate::gemini) struct Content {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub role: Option<String>,
    #[serde(default)]
    pub parts: Vec<Part>,
}

/// `parts[]` 의 한 entry — `text` / `functionCall` / `functionResponse`
/// 중 *정확히 하나* 의 top-level field 보유. Gemini 는 field 존재로 분기.
///
/// `#[serde(untagged)]` — 각 variant 의 required field 가 unique 한 이름
/// (`text` / `functionCall` / `functionResponse`) 이라 deserialization
/// 모호성 없음.
///
/// FUG-98 — `FunctionCall` variant 가 `thoughtSignature` sibling field 흡수.
/// gemini-3.x 에서 functionCall part 의 sibling 으로 동봉 + 다음 turn 의
/// request 에 *required* 로 다시 동봉을 요구. 부재 시 INVALID_ARGUMENT 400.
/// gemini-2.5 에서는 *optional* — 응답 부재 시 None default + 송신 시
/// `skip_serializing_if` 로 field 부재. parallel call 에서는 *첫 번째*
/// functionCall part 에만 sig 동봉이 Gemini contract — 두 번째 이후는
/// 자연 None.
///
/// FUG-99 — `Text` variant 도 동일 sibling field 흡수. gemini-3.x text part
/// 는 *recommended-not-required* — 누락해도 400 부재. 응답에서 도착하면 None
/// 이 아닌 값으로 deserialize, 송신 시 None 은 `skip_serializing_if` 로 field
/// 부재.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(in crate::gemini) enum Part {
    Text {
        text: String,
        #[serde(
            rename = "thoughtSignature",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        thought_signature: Option<String>,
    },
    FunctionCall {
        #[serde(rename = "functionCall")]
        function_call: FunctionCall,
        #[serde(
            rename = "thoughtSignature",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        thought_signature: Option<String>,
    },
    FunctionResponse {
        #[serde(rename = "functionResponse")]
        function_response: FunctionResponse,
    },
}

/// model 이 발화한 tool 호출.
///
/// FUG-88 (2026-06-02 진단으로 확정) — Google AI Studio API 의 gemini-2.5-flash
/// streamGenerateContent 응답 안 `functionCall` part 에 *`id` 필드 자체 부재*.
/// fug-llm 의 `stream::to_tool_call_chunk` 가 id 부재 시 `fug_call_N` 형식
/// 합성 id 를 발화 (그 fix 의 wire-level 책임 표면이 본 struct). `id` field
/// 는 *request 송신 안 fug 합성 id 를 그대로 동봉* + *response 수신 안 부재
/// 가능* 의 양쪽 path 를 흡수 → `Option`. 향후 Gemini 가 server 에서 id 를
/// 발화하는 contract 로 진입하면 그 값을 그대로 사용 (별 코드 변경 부재).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(in crate::gemini) struct FunctionCall {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub id: Option<String>,
    pub name: String,
    pub args: serde_json::Value,
}

/// client 가 회신하는 tool 결과. `response` 는 임의 JSON object —
/// 관례적으로 `{"output": ...}` 또는 `{"error": ...}` 형태.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(in crate::gemini) struct FunctionResponse {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub id: Option<String>,
    pub name: String,
    pub response: serde_json::Value,
}

/// `tools[]` 의 한 entry — Gemini 는 *wrapper* (`functionDeclarations`
/// 배열) 안에 declaration 묶음. anthropic 의 평탄한 `tools` 와 구조가 다름.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::gemini) struct Tool {
    #[serde(rename = "functionDeclarations")]
    pub function_declarations: Vec<FunctionDeclaration>,
}

/// `functionDeclarations[]` 의 한 entry — name + description + parameters
/// (OpenAPI 3.0.3 subset). schema 호환 fallback 은 `request` 모듈 책임.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(in crate::gemini) struct FunctionDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}
