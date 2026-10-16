//! `LlmRequest` → `wire::ChatCompletionRequest` 변환 (순수 함수).
//!
//! ground-truth § 6 errors-as-data — 변환 단계의 *하드 실패* (tool schema
//! parse 실패) 만 `RequestBuildError` 데이터화. ReasoningTrace /
//! ReasoningContext 는 *silent drop* (Chat Completions 가 reasoning round-trip
//! 부재).
//!
//! # 변환 규칙 요약
//!
//! - `LlmRequest.model` → wire `model` 그대로.
//! - `LlmRequest.system_prompt` → 첫 `ChatMessage::System` prepend.
//! - `LlmMessage::System` → `ChatMessage::System`.
//! - `LlmMessage::User` → `ChatMessage::User`.
//! - `LlmMessage::Assistant`:
//!   - `LlmContent::Text` 들은 *빈 separator concat* → `content: Some("...")`.
//!   - `LlmContent::ToolCall` 들은 `tool_calls.push(ToolCallObject)`.
//!   - `LlmContent::ReasoningTrace` / `ReasoningContext` 는 silent drop.
//!   - 결과: content (Option) + tool_calls (Vec) 의 한 `Assistant` entry.
//! - `LlmMessage::ToolResult` → `ChatMessage::Tool { tool_call_id, content }`.
//! - `LlmRequest.tools` → wire `tools` (`Tool::Function` nested function).
//!   `input_schema` parse 실패 → `Err(ToolSchemaNotJson)`.
//! - `stream: true`, `stream_options.include_usage: true` 항상 동봉.
//! - `max_tokens` → `max_completion_tokens`. `temperature` 는 그대로 전달.

use fug_types::{LlmContent, LlmMessage, LlmRequest};
use thiserror::Error;

use super::wire::{
    ChatCompletionRequest, ChatMessage, ChatToolFunction, FUNCTION_TOOL_KIND, StreamOptions, Tool,
    ToolCallFunction, ToolCallObject,
};

/// `build()` 의 결과 — wire body + warnings.
///
/// `warnings` 는 schema 호환 fallback (향후 task) 의 누적 통로.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BuiltRequest {
    pub body: ChatCompletionRequest,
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
}

/// `LlmRequest` → Chat Completions wire body + warnings.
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

    let mut wire_messages: Vec<ChatMessage> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // system_prompt 가 있으면 첫 system message 로 prepend.
    if let Some(sys) = system_prompt {
        wire_messages.push(ChatMessage::System { content: sys });
    }

    for msg in messages.into_iter() {
        match msg {
            LlmMessage::System { content } => {
                wire_messages.push(ChatMessage::System { content });
            }
            LlmMessage::User { content } => {
                wire_messages.push(ChatMessage::User { content });
            }
            // FUG-105 — UserMultimodal 은 *provider-tagged opaque blob* entry
            // path. M1 자리 OpenAI Responses 만 자기 tag 디코드 → wire 동봉.
            // chat_completions 는 multimodal 미지원 (별 task) → 무조건 drop +
            // warning. 후속 chat_completions multimodal 지원 시 본 분기를
            // *provider_tag == OpenAI 일 때 wire 변환* 으로 확장 (같은 variant
            // 재활용).
            LlmMessage::UserMultimodal { provider_tag, .. } => {
                warnings.push(format!(
                    "openai chat_completions: user multimodal from {provider_tag:?} dropped (chat_completions does not support multimodal in M1)"
                ));
            }
            LlmMessage::Assistant { content } => {
                wire_messages.push(build_assistant(content));
            }
            LlmMessage::ToolResult(tr) => {
                wire_messages.push(ChatMessage::Tool {
                    tool_call_id: tr.call_id.0,
                    content: tr.details,
                });
            }
        }
    }

    let wire_tools = build_tools(tools)?;

    let body = ChatCompletionRequest {
        model,
        messages: wire_messages,
        tools: wire_tools,
        tool_choice: None,
        stream: Some(true),
        stream_options: Some(StreamOptions {
            include_usage: true,
        }),
        max_completion_tokens: max_tokens,
        temperature,
        top_p: None,
        parallel_tool_calls: None,
    };

    Ok(BuiltRequest { body, warnings })
}

/// Assistant 의 `Vec<LlmContent>` → 하나의 `ChatMessage::Assistant`.
///
/// - Text 들은 빈 separator 로 concat → content. 빈 결과면 None.
/// - ToolCall 들은 ToolCallObject vec.
/// - ReasoningTrace / ReasoningContext 는 silent drop (Chat Completions 가
///   reasoning round-trip 모델링 부재).
fn build_assistant(content: Vec<LlmContent>) -> ChatMessage {
    let mut text_buf = String::new();
    let mut tool_calls: Vec<ToolCallObject> = Vec::new();
    for c in content {
        match c {
            LlmContent::Text { text } => {
                text_buf.push_str(&text);
            }
            LlmContent::ToolCall {
                id,
                name,
                arguments,
            } => {
                tool_calls.push(ToolCallObject {
                    id: id.0,
                    kind: FUNCTION_TOOL_KIND.into(),
                    function: ToolCallFunction { name, arguments },
                });
            }
            LlmContent::ReasoningTrace { .. } => {
                // Chat Completions 는 reasoning trace 를 wire 에 표현하지 않는다 —
                // silent drop.
            }
            LlmContent::ReasoningContext { .. } => {
                // Chat Completions 는 reasoning round-trip 부재 —
                // provider_tag 무관 silent drop.
            }
        }
    }
    let content_field = if text_buf.is_empty() {
        None
    } else {
        Some(text_buf)
    };
    ChatMessage::Assistant {
        content: content_field,
        tool_calls,
    }
}

fn build_tools(tools: Vec<fug_types::ToolSchema>) -> Result<Vec<Tool>, RequestBuildError> {
    let mut out = Vec::new();
    for t in tools {
        let parameters: serde_json::Value = serde_json::from_str(&t.input_schema).map_err(|e| {
            RequestBuildError::ToolSchemaNotJson {
                tool_name: t.name.clone(),
                source: e,
            }
        })?;
        out.push(Tool::Function {
            function: ChatToolFunction {
                name: t.name,
                description: t.description,
                parameters,
            },
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use fug_types::{LlmContent, LlmMessage, LlmRequest, ProviderId, ToolCallId, ToolResult};
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    const TEST_MODEL: &str = "gpt-4o";

    fn build_ok(req: LlmRequest) -> BuiltRequest {
        build(req).expect("build succeeds")
    }

    #[rstest]
    fn system_prompt_field_prepends_system_message() {
        // arrange — `LlmRequest.system_prompt` field 가 messages 의 첫 entry
        // 로 system role 을 prepend 하는 경로.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.system_prompt = Some("You are helpful.".into());
        req.messages.push(LlmMessage::User {
            content: "hi".into(),
        });

        // act
        let built = build_ok(req);

        // assert
        assert_eq!(2, built.body.messages.len());
        match &built.body.messages[0] {
            ChatMessage::System { content } => assert_eq!("You are helpful.", content),
            other => panic!("expected System, got: {other:?}"),
        }
        match &built.body.messages[1] {
            ChatMessage::User { content } => assert_eq!("hi", content),
            other => panic!("expected User, got: {other:?}"),
        }
    }

    #[rstest]
    fn system_message_in_messages_list_converts_to_chat_system() {
        // arrange — `LlmMessage::System` variant (messages list 안에 등장).
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::System {
            content: "system rule".into(),
        });
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });

        // act
        let built = build_ok(req);

        // assert
        assert_eq!(2, built.body.messages.len());
        match &built.body.messages[0] {
            ChatMessage::System { content } => assert_eq!("system rule", content),
            other => panic!("expected System, got: {other:?}"),
        }
    }

    #[rstest]
    fn assistant_text_only_emits_content_string() {
        // arrange — Assistant 안 단일 Text → content: Some + tool_calls: empty.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });
        req.messages.push(LlmMessage::Assistant {
            content: vec![LlmContent::Text {
                text: "answer".into(),
            }],
        });

        // act
        let built = build_ok(req);

        // assert
        match &built.body.messages[1] {
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                assert_eq!(Some("answer".to_string()), *content);
                assert!(tool_calls.is_empty());
            }
            other => panic!("expected Assistant, got: {other:?}"),
        }
    }

    #[rstest]
    fn assistant_text_only_concats_multiple_text_parts() {
        // arrange — Assistant 안 *여러 Text* 가 빈 separator 로 concat.
        // 모델이 만든 *연속한 token 묶음* 의 의도 보존.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });
        req.messages.push(LlmMessage::Assistant {
            content: vec![
                LlmContent::Text {
                    text: "Hello ".into(),
                },
                LlmContent::Text {
                    text: "world".into(),
                },
            ],
        });

        // act
        let built = build_ok(req);

        // assert
        match &built.body.messages[1] {
            ChatMessage::Assistant { content, .. } => {
                assert_eq!(Some("Hello world".to_string()), *content);
            }
            other => panic!("expected Assistant, got: {other:?}"),
        }
    }

    #[rstest]
    fn assistant_tool_calls_only_emits_content_null_and_tool_calls() {
        // arrange — Assistant 안 ToolCall 만 → content: None + tool_calls 동봉.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "search".into(),
        });
        req.messages.push(LlmMessage::Assistant {
            content: vec![LlmContent::ToolCall {
                id: ToolCallId("call_abc".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            }],
        });

        // act
        let built = build_ok(req);

        // assert — content: None (직렬화에서 skip), tool_calls 1건.
        match &built.body.messages[1] {
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                assert_eq!(None, *content);
                assert_eq!(1, tool_calls.len());
                assert_eq!("call_abc", tool_calls[0].id);
                assert_eq!("function", tool_calls[0].kind);
                assert_eq!("search", tool_calls[0].function.name);
                assert_eq!(r#"{"q":"rust"}"#, tool_calls[0].function.arguments);
            }
            other => panic!("expected Assistant, got: {other:?}"),
        }
    }

    #[rstest]
    fn assistant_mixed_text_and_tool_call_emits_content_string_and_tool_calls() {
        // arrange — Assistant 안 Text + ToolCall 혼합. content 에는 Text 만
        // concat, tool_calls 에는 ToolCall 만.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "search".into(),
        });
        req.messages.push(LlmMessage::Assistant {
            content: vec![
                LlmContent::Text {
                    text: "Looking up...".into(),
                },
                LlmContent::ToolCall {
                    id: ToolCallId("call_1".into()),
                    name: "search".into(),
                    arguments: r#"{"q":"rust"}"#.into(),
                },
            ],
        });

        // act
        let built = build_ok(req);

        // assert
        match &built.body.messages[1] {
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                assert_eq!(Some("Looking up...".to_string()), *content);
                assert_eq!(1, tool_calls.len());
                assert_eq!("call_1", tool_calls[0].id);
            }
            other => panic!("expected Assistant, got: {other:?}"),
        }
    }

    #[rstest]
    fn tool_result_converts_to_tool_role_with_tool_call_id() {
        // arrange — `LlmMessage::ToolResult` 가 `ChatMessage::Tool` 로 변환.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::ToolResult(ToolResult {
            call_id: ToolCallId("call_abc".into()),
            details: "found".into(),
            is_error: false,
        }));

        // act
        let built = build_ok(req);

        // assert
        match &built.body.messages[0] {
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                assert_eq!("call_abc", tool_call_id);
                assert_eq!("found", content);
            }
            other => panic!("expected Tool, got: {other:?}"),
        }
    }

    #[rstest]
    fn reasoning_trace_and_context_are_dropped_silently() {
        // arrange — Assistant 안 ReasoningTrace + ReasoningContext 가 *모두*
        // drop. provider_tag 무관 — OpenAI / Gemini / Anthropic 의 어떤 tag 도
        // Chat Completions 가 reasoning round-trip 을 하지 않으므로 drop.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::Assistant {
            content: vec![
                LlmContent::ReasoningTrace {
                    text: "internal".into(),
                    signature: Some("sig".into()),
                },
                LlmContent::ReasoningContext {
                    provider_tag: ProviderId::OpenAI,
                    opaque_payload: "blob_oai".into(),
                },
                LlmContent::ReasoningContext {
                    provider_tag: ProviderId::Gemini,
                    opaque_payload: "blob_gem".into(),
                },
                LlmContent::Text {
                    text: "visible".into(),
                },
            ],
        });

        // act
        let built = build_ok(req);

        // assert — Assistant 의 content: text 만, tool_calls: empty. reasoning
        // 의 wire 흔적 부재.
        match &built.body.messages[0] {
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                assert_eq!(Some("visible".to_string()), *content);
                assert!(tool_calls.is_empty());
            }
            other => panic!("expected Assistant, got: {other:?}"),
        }
    }

    #[rstest]
    fn tools_convert_to_nested_function_object() {
        // arrange — Responses 의 flat `{type, name, description, parameters}`
        // 와 다르게 *function nested object* 모양으로 변환.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });
        req.tools.push(fug_types::ToolSchema {
            name: "search".into(),
            description: "Web search".into(),
            input_schema: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
        });

        // act
        let built = build_ok(req);

        // assert
        assert_eq!(1, built.body.tools.len());
        let Tool::Function { function } = &built.body.tools[0];
        assert_eq!("search", function.name);
        assert_eq!("Web search", function.description);
        assert_eq!(
            json!({"type":"object","properties":{"q":{"type":"string"}}}),
            function.parameters,
        );
    }

    #[rstest]
    fn tool_schema_with_invalid_json_returns_request_build_error_with_tool_name() {
        // arrange — input_schema 가 깨진 JSON.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.tools.push(fug_types::ToolSchema {
            name: "broken_tool".into(),
            description: "broken".into(),
            input_schema: "not-json".into(),
        });

        // act
        let err = build(req).expect_err("build should fail");

        // assert — Display impl 의 메시지에 tool_name + "tool schema not JSON" 포함.
        let msg = format!("{err}");
        assert!(msg.contains("tool schema not JSON"));
        assert!(msg.contains("broken_tool"));
        match err {
            RequestBuildError::ToolSchemaNotJson { tool_name, .. } => {
                assert_eq!("broken_tool", tool_name);
            }
        }
    }

    #[rstest]
    fn include_usage_always_true_and_stream_true() {
        // arrange — 모든 request 가 stream: true + stream_options.include_usage:
        // true 를 자동 동봉. Done event 의 usage 도달 보장.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });

        // act
        let built = build_ok(req);

        // assert
        assert_eq!(Some(true), built.body.stream);
        let stream_options = built.body.stream_options.as_ref().expect("stream_options");
        assert!(stream_options.include_usage);
    }

    #[rstest]
    fn max_tokens_maps_to_max_completion_tokens() {
        // arrange — `LlmRequest.max_tokens` → wire `max_completion_tokens`
        // (Chat Completions 의 새 이름; 옛 `max_tokens` 는 deprecated).
        let mut req = LlmRequest::new(TEST_MODEL);
        req.max_tokens = Some(4096);
        req.temperature = Some(0.7);
        req.messages.push(LlmMessage::User {
            content: "q".into(),
        });

        // act
        let built = build_ok(req);

        // assert
        assert_eq!(Some(4096), built.body.max_completion_tokens);
        assert_eq!(Some(0.7), built.body.temperature);
    }

    // ─── FUG-105 — UserMultimodal silent drop + warning ────────────

    #[rstest]
    fn fug105_user_multimodal_drops_with_warning_and_preserves_text_only() {
        // arrange — UserMultimodal { OpenAI, .. } 가 chat_completions build 에
        // 도달. chat_completions 는 M1 자리 multimodal 미지원 → drop + warning.
        // text-only User 가 함께 있으면 정상 변환 보존.
        let mut req = LlmRequest::new(TEST_MODEL);
        req.messages.push(LlmMessage::User {
            content: "first".into(),
        });
        req.messages.push(LlmMessage::UserMultimodal {
            provider_tag: ProviderId::OpenAI,
            opaque_payload: r#"[{"type":"input_text","text":"x"}]"#.into(),
        });
        req.messages.push(LlmMessage::User {
            content: "second".into(),
        });

        // act
        let built = build_ok(req);

        // assert — text-only 2개만 wire 도달. warnings 1 entry.
        assert_eq!(2, built.body.messages.len());
        assert!(matches!(
            &built.body.messages[0],
            ChatMessage::User { content } if content == "first"
        ));
        assert!(matches!(
            &built.body.messages[1],
            ChatMessage::User { content } if content == "second"
        ));
        assert_eq!(1, built.warnings.len());
        assert!(
            built.warnings[0].contains("user multimodal"),
            "warning: {}",
            built.warnings[0]
        );
    }
}
