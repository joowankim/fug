//! OpenAI Chat Completions API 의 *전송 직렬화 모양* — serde derive only.
//!
//! 본 모듈은 *비즈니스 로직 0* 가정 — `LlmRequest` ↔ `ChatCompletionRequest`
//! 변환은 `request` 모듈, chunk → `LlmStreamEvent` 변환은 `stream` 모듈
//! 책임. 본 모듈은 *wire 모양만* 정의.
//!
//! # Responses API 와의 모양 차이
//!
//! - `messages: Vec<ChatMessage>` (role 분기, flat) ↔ Responses 의 `input:
//!   Vec<InputItem>` (type 분기).
//! - `tools: [{type: "function", function: {name, description, parameters}}]`
//!   (function nested) ↔ Responses 의 `[{type, name, description, parameters}]`
//!   (flat).
//! - Streaming: 단일 `chat.completion.chunk` 안 `delta` 의 *부분 모양* 분기
//!   ↔ Responses 의 `type: "response.X"` semantic event 분기.
//! - Stop signal: `data: [DONE]` sentinel (JSON 부재) ↔ Responses 의
//!   `response.completed` event.
//! - Reasoning round-trip 부재 — `reasoning` / `include` / `store` 필드 부재.
//!
//! # 누락 의도
//!
//! 시드 단계 — multimodal (image_url / audio) / structured output
//! (`response_format`) / logprobs / `n > 1` 등 *fug 가 M1 에서 사용 안 하는*
//! 필드 부재. struct 들에 `#[serde(deny_unknown_fields)]` 부재 — 응답에 알 수
//! 없는 필드 도착해도 silent ignore (호환성 ↑).

use serde::{Deserialize, Serialize};

/// `tool_calls[i].type` 의 고정값 — 시드 단계 의 유일한 tool 종류 (function).
/// 다른 tool 종류 (web_search 등) 추가 시 enum 으로 승격.
pub(super) const FUNCTION_TOOL_KIND: &str = "function";

// ─── Request body ────────────────────────────────────────────────────

/// `POST /v1/chat/completions` request body — Chat Completions API 의 *송신*
/// 모양.
///
/// `stream_options.include_usage: true` 가 마지막 chunk 직전의 usage chunk
/// 도착 보장. 본 sub-module 은 *항상 true* 로 동봉 → Done event 의 usage 도달
/// 안전.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "tool_choice")]
    pub tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "stream_options")]
    pub stream_options: Option<StreamOptions>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "max_completion_tokens"
    )]
    pub max_completion_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "parallel_tool_calls")]
    pub parallel_tool_calls: Option<bool>,
}

/// `messages` array 의 한 entry — system / user / assistant / tool 중 하나.
/// `role` 필드로 분기 (internally tagged).
///
/// M1 시드 — user content 는 *text only*. multimodal (image_url 등) 은 별
/// task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role")]
pub(super) enum ChatMessage {
    #[serde(rename = "system")]
    System { content: String },
    #[serde(rename = "user")]
    User { content: String },
    /// content 는 `Option<String>` — tool_calls 만 있을 때 null. tool_calls 는
    /// 빈 vec 면 직렬화 부재.
    #[serde(rename = "assistant")]
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        content: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        tool_calls: Vec<ToolCallObject>,
    },
    /// `tool` role — multi-turn 의 ToolResult 대응. `tool_call_id` 가 직전
    /// assistant 의 `tool_calls[i].id` 와 짝.
    #[serde(rename = "tool")]
    Tool {
        tool_call_id: String,
        content: String,
    },
}

/// Assistant 의 `tool_calls` array 의 한 entry — `{id, type: "function",
/// function: {name, arguments}}`. M1 은 function tool 만.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct ToolCallObject {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

/// `tool_calls[i].function` — name + arguments(JSON string).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

/// `tools` array 의 한 entry — `function` nested object 모양. Responses 의
/// flat `{type, name, description, parameters}` 와 다름.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub(super) enum Tool {
    #[serde(rename = "function")]
    Function { function: ChatToolFunction },
}

/// `tools[i].function` — name + description + JSON Schema parameters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ChatToolFunction {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// `stream_options` — `include_usage: true` 가 마지막 usage chunk 발화 trigger.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct StreamOptions {
    pub include_usage: bool,
}

// ─── Streaming chunk ─────────────────────────────────────────────────

/// `chat.completion.chunk` — `data: { ... }` 의 JSON 모양. 본 chunk 가
/// streaming 의 *모든* 정보 운반자 (Responses 의 semantic event 와 달리).
/// `delta` 의 *부분 모양* (content / tool_calls / role) + `finish_reason` +
/// `usage` 가 분기 키.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ChatCompletionChunk {
    pub id: String,
    pub object: String,
    #[serde(default)]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

/// `choices[i]` — index + delta + finish_reason. usage chunk 에서는 choices 가
/// 빈 vec.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Choice {
    pub index: u32,
    pub delta: Delta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// `delta` — text token + tool_calls chunk + 첫 chunk 의 role 안내. 부재
/// field 는 default (None / empty Vec) — 한 chunk 가 동시에 모두 도착할 수
/// 도 없을 수도.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Delta {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

/// `delta.tool_calls[i]` — `index` 가 *parallel tool calls 의 누적 키*. 첫
/// 등장 시 `id` + `function.name` 동봉, 후속은 `function.arguments` 만 동봉.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ToolCallDelta {
    pub index: u32,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<ToolCallFunctionDelta>,
}

/// `delta.tool_calls[i].function` — name 은 첫 chunk 만, arguments 는 누적.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ToolCallFunctionDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// `usage` — prompt + completion + total token 카운트. Chat Completions 는
/// `prompt_tokens` / `completion_tokens` 이름 사용 (Responses 의 `input_tokens` /
/// `output_tokens` 와 이름 다름).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
}

// ─── StreamEvent (raw SSE event → 의미 분기) ────────────────────────

/// SSE event 의 의미 분기. inner JSON parse 의 *전/후* 분리:
///
/// - `Chunk(ChatCompletionChunk)` — 정상 `data: { JSON ... }` path.
/// - `Done` — `data: [DONE]` sentinel. JSON 부재 신호. `client.rs::
///   parse_sse_event` 가 raw `event.data == "[DONE]"` 비교로 변환.
///
/// 본 enum 자체는 serde derive 부재 — JSON 으로부터 *직접* 만들어지지 않고
/// `parse_sse_event` 의 함수가 합성한다.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum StreamEvent {
    Chunk(ChatCompletionChunk),
    Done,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    // ─── Request body serialize ─────────────────────────────────────

    #[rstest]
    fn request_body_serialize_minimal_user_only() {
        // arrange — model + messages(user) 만, 나머지 default.
        let body = ChatCompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![ChatMessage::User {
                content: "hi".into(),
            }],
            tools: Vec::new(),
            tool_choice: None,
            stream: None,
            stream_options: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            parallel_tool_calls: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — tools / stream / stream_options 등 모두 부재
        // (skip_serializing_if).
        assert_eq!(
            json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "hi"}],
            }),
            value,
        );
    }

    #[rstest]
    fn request_body_serialize_with_tools_and_stream_options() {
        // arrange — tools (function nested) + stream_options.include_usage true.
        let body = ChatCompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![ChatMessage::User {
                content: "search rust".into(),
            }],
            tools: vec![Tool::Function {
                function: ChatToolFunction {
                    name: "search".into(),
                    description: "Web search".into(),
                    parameters: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                },
            }],
            tool_choice: None,
            stream: Some(true),
            stream_options: Some(StreamOptions {
                include_usage: true,
            }),
            max_completion_tokens: Some(4096),
            temperature: None,
            top_p: None,
            parallel_tool_calls: Some(true),
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — function nested object (Responses 의 flat 와 다름).
        assert_eq!(
            json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "search rust"}],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "search",
                        "description": "Web search",
                        "parameters": {"type": "object", "properties": {"q": {"type": "string"}}},
                    },
                }],
                "stream": true,
                "stream_options": {"include_usage": true},
                "max_completion_tokens": 4096,
                "parallel_tool_calls": true,
            }),
            value,
        );
    }

    #[rstest]
    fn request_body_serialize_assistant_with_tool_calls() {
        // arrange — assistant message: content null + tool_calls 동봉.
        let body = ChatCompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![
                ChatMessage::User {
                    content: "search".into(),
                },
                ChatMessage::Assistant {
                    content: None,
                    tool_calls: vec![ToolCallObject {
                        id: "call_abc".into(),
                        kind: "function".into(),
                        function: ToolCallFunction {
                            name: "search".into(),
                            arguments: r#"{"q":"rust"}"#.into(),
                        },
                    }],
                },
            ],
            tools: Vec::new(),
            tool_choice: None,
            stream: None,
            stream_options: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            parallel_tool_calls: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — assistant message: content *부재* (None → skip), tool_calls
        // 동봉.
        let messages = value.get("messages").expect("messages");
        let assistant = &messages[1];
        assert_eq!("assistant", assistant.get("role").and_then(|v| v.as_str()).unwrap());
        assert!(
            assistant.get("content").is_none(),
            "content: None 은 skip_serializing_if 로 직렬화 부재",
        );
        let tool_calls = assistant.get("tool_calls").and_then(|v| v.as_array()).unwrap();
        assert_eq!(1, tool_calls.len());
        assert_eq!(
            json!({
                "id": "call_abc",
                "type": "function",
                "function": {"name": "search", "arguments": r#"{"q":"rust"}"#},
            }),
            tool_calls[0],
        );
    }

    #[rstest]
    fn request_body_serialize_tool_message_with_call_id() {
        // arrange — `tool` role: tool_call_id + content.
        let body = ChatCompletionRequest {
            model: "gpt-4o".into(),
            messages: vec![ChatMessage::Tool {
                tool_call_id: "call_abc".into(),
                content: "found".into(),
            }],
            tools: Vec::new(),
            tool_choice: None,
            stream: None,
            stream_options: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            parallel_tool_calls: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — `tool` role 의 tool_call_id 동봉.
        assert_eq!(
            json!({
                "model": "gpt-4o",
                "messages": [{
                    "role": "tool",
                    "tool_call_id": "call_abc",
                    "content": "found",
                }],
            }),
            value,
        );
    }

    // ─── Streaming chunk deserialize ────────────────────────────────

    #[rstest]
    fn chunk_deserialize_delta_role_only() {
        // arrange — 첫 chunk: delta.role = "assistant" 만.
        let raw = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant"},
            }],
        });

        // act
        let chunk: ChatCompletionChunk = serde_json::from_value(raw).expect("deserialize");

        // assert
        assert_eq!("chatcmpl-abc", chunk.id);
        assert_eq!("chat.completion.chunk", chunk.object);
        assert_eq!(1, chunk.choices.len());
        assert_eq!(Some("assistant".to_string()), chunk.choices[0].delta.role);
        assert_eq!(None, chunk.choices[0].delta.content);
        assert!(chunk.choices[0].delta.tool_calls.is_none());
        assert_eq!(None, chunk.choices[0].finish_reason);
    }

    #[rstest]
    fn chunk_deserialize_delta_content() {
        // arrange — text token chunk: delta.content = "<token>".
        let raw = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {"content": "Hello"},
            }],
        });

        // act
        let chunk: ChatCompletionChunk = serde_json::from_value(raw).expect("deserialize");

        // assert
        assert_eq!(Some("Hello".to_string()), chunk.choices[0].delta.content);
    }

    #[rstest]
    fn chunk_deserialize_delta_tool_calls_first() {
        // arrange — 첫 tool_calls chunk: id + function.name 동봉.
        let raw = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": {"name": "search", "arguments": ""},
                    }],
                },
            }],
        });

        // act
        let chunk: ChatCompletionChunk = serde_json::from_value(raw).expect("deserialize");

        // assert
        let tool_calls = chunk.choices[0]
            .delta
            .tool_calls
            .as_ref()
            .expect("tool_calls present");
        assert_eq!(1, tool_calls.len());
        assert_eq!(0, tool_calls[0].index);
        assert_eq!(Some("call_abc".to_string()), tool_calls[0].id);
        let function = tool_calls[0].function.as_ref().expect("function present");
        assert_eq!(Some("search".to_string()), function.name);
        assert_eq!(Some(String::new()), function.arguments);
    }

    #[rstest]
    fn chunk_deserialize_delta_tool_calls_continuation() {
        // arrange — 후속 tool_calls chunk: index + function.arguments 만 (id /
        // function.name 부재).
        let raw = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": {"arguments": r#"{"q":"rust"}"#},
                    }],
                },
            }],
        });

        // act
        let chunk: ChatCompletionChunk = serde_json::from_value(raw).expect("deserialize");

        // assert
        let tool_calls = chunk.choices[0]
            .delta
            .tool_calls
            .as_ref()
            .expect("tool_calls present");
        assert_eq!(None, tool_calls[0].id);
        let function = tool_calls[0].function.as_ref().expect("function present");
        assert_eq!(None, function.name);
        assert_eq!(Some(r#"{"q":"rust"}"#.to_string()), function.arguments);
    }

    #[rstest]
    fn chunk_deserialize_finish_reason_stop_and_tool_calls() {
        // arrange — finish chunk 두 종류 (stop / tool_calls).
        let raw_stop = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        });
        let raw_tool_calls = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
        });

        // act
        let stop_chunk: ChatCompletionChunk = serde_json::from_value(raw_stop).expect("stop");
        let tc_chunk: ChatCompletionChunk =
            serde_json::from_value(raw_tool_calls).expect("tool_calls");

        // assert
        assert_eq!(Some("stop".to_string()), stop_chunk.choices[0].finish_reason);
        assert_eq!(
            Some("tool_calls".to_string()),
            tc_chunk.choices[0].finish_reason,
        );
    }

    #[rstest]
    fn chunk_deserialize_usage_chunk_with_empty_choices() {
        // arrange — usage chunk: choices: [] + usage 동봉. finish chunk 직후
        // 도착.
        let raw = json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion.chunk",
            "choices": [],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 2,
                "total_tokens": 12,
            },
        });

        // act
        let chunk: ChatCompletionChunk = serde_json::from_value(raw).expect("deserialize");

        // assert
        assert!(chunk.choices.is_empty());
        let usage = chunk.usage.expect("usage present");
        assert_eq!(10, usage.prompt_tokens);
        assert_eq!(2, usage.completion_tokens);
        assert_eq!(12, usage.total_tokens);
    }
}
