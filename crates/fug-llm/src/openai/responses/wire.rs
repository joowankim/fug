//! OpenAI Responses API 의 *전송 직렬화 모양* — serde derive only.
//!
//! 본 모듈은 *비즈니스 로직 0* 가정 — `LlmRequest` ↔ `CreateResponseRequest`
//! 변환은 `request` 모듈, SSE event → `LlmStreamEvent` 변환은 `stream`
//! 모듈 책임. 본 모듈은 *wire 모양만* 정의.
//!
//! # 모양 출처
//!
//! OpenAI Responses API doc (`developers.openai.com/api/docs/api-reference/responses`).
//! Chat Completions API (`/v1/chat/completions`) 는 별 task (FUG-106).
//!
//! # 누락 의도
//!
//! 시드 단계 — multimodal (image/audio) / batch / fine-tuning / structured
//! output / web_search / file_search / code_interpreter 등 *fug 가 M1 에서
//! 사용 안 하는* 필드 부재. struct 들은 `#[serde(deny_unknown_fields)]` 안
//! 부착이라 *응답에 알 수 없는 필드* 도착해도 silent ignore (호환성 ↑).
//!
//! # 패턴 — internally tagged enum
//!
//! Gemini 의 untagged 패턴 (`field 존재로 variant 분기`) 과 달리 OpenAI 는
//! *모든 item 에 명시적 `type` field* 가 있어 `#[serde(tag = "type")]`
//! internally tagged 가 자연. SSE event 도 `type` field 로 분기.

// FUG-102 시드 단계 — wire body 의 caller (request/stream/client body) 는
// 후속 step. 본 step (step 2) 은 wire 모양 + 단위 test 한정이라 lib path
// 에 caller 부재. dead_code 경고 회피.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

// ─── Request body ────────────────────────────────────────────────────

/// `POST /v1/responses` request body — Responses API 의 *송신* 모양.
///
/// `store: false` (M1 stateless) — server 가 응답을 보관하지 않음.
/// `include: ["reasoning.encrypted_content"]` 가 reasoning items 의
/// multi-turn round-trip 의 필수 조건 (stateless 환경).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct CreateResponseRequest {
    pub model: String,
    pub input: Vec<InputItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningConfig>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "max_output_tokens")]
    pub max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "parallel_tool_calls"
    )]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "tool_choice")]
    pub tool_choice: Option<serde_json::Value>,
}

/// `input` array 의 한 entry — message / function_call / function_call_output
/// / reasoning 중 하나. `type` field 로 분기 (internally tagged).
///
/// FUG-102 시드 단계 — 멀티모달 content (image/audio) 는 본 enum 의 새
/// variant 로 후속 task (FUG-108) 에서 추가.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum InputItem {
    #[serde(rename = "message")]
    Message {
        role: String,
        content: MessageContent,
    },
    #[serde(rename = "function_call")]
    FunctionCall {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        id: Option<String>,
        call_id: String,
        name: String,
        arguments: String,
    },
    #[serde(rename = "function_call_output")]
    FunctionCallOutput { call_id: String, output: String },
    /// FUG-102 — reasoning item round-trip 의 핵심 wire 모양. 응답에서 도착한
    /// reasoning item 을 다음 turn 의 input 에 *원본 그대로* 동봉 →
    /// stateless multi-turn 에서 reasoning 컨텍스트 복원 (`encrypted_content`).
    #[serde(rename = "reasoning")]
    Reasoning {
        id: String,
        #[serde(default)]
        summary: Vec<SummaryPart>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        encrypted_content: Option<String>,
    },
}

/// `message.content` — string 또는 part array 의 untagged enum. 송신 측
/// (user input) 은 string 또는 InputText parts 의 어느 한쪽 사용 가능.
/// 수신 측 (assistant output) 은 OutputText parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// `content` array 의 한 entry — input_text / input_image / input_file
/// (사용자 입력 멀티모달) 또는 output_text (모델 출력). `type` field 로 분기.
///
/// FUG-105 — `InputImage` / `InputFile` variant 가 OpenAI Responses API 의
/// *Image inputs* / *File inputs* 모양 직 반영. 사용자 (driver) 가
/// `LlmMessage::UserMultimodal` 의 `opaque_payload` 에 본 variant 의 JSON
/// serialize 형식으로 발화 → adapter 가 parse 후 `MessageContent::Parts` 로 동봉.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum ContentPart {
    #[serde(rename = "input_text")]
    InputText { text: String },
    #[serde(rename = "output_text")]
    OutputText { text: String },
    /// FUG-105 — image input. `image_url` 은 *세 형식 모두 수용* — data URL
    /// (`data:image/png;base64,...`) / HTTP(S) URL / 이미 업로드된 file_id 의
    /// reference URL. `detail` 은 image-token 가격 정책 control
    /// (`low` / `high` / `auto`) — opt-in.
    #[serde(rename = "input_image")]
    InputImage {
        image_url: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        detail: Option<String>,
    },
    /// FUG-105 — file input. `file_id` (이미 업로드된 file) 또는 inline base64
    /// (`file_data` + `filename`) 둘 중 한 쪽 필요. OpenAI server 자리 검증
    /// (HTTP 400) — fug 는 wire schema 직 반영 + 모두 `Option`.
    #[serde(rename = "input_file")]
    InputFile {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        file_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        file_data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        filename: Option<String>,
    },
}

/// `reasoning.summary` array 의 한 entry — `summary_text` 가 유일한 시드.
/// 향후 다른 summary type 도착 시 variant 추가 가능 (forward-compat).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(super) enum SummaryPart {
    #[serde(rename = "summary_text")]
    SummaryText { text: String },
}

/// `tools` array 의 한 entry — `function` 이 유일한 시드. 향후 다른 tool
/// type (web_search / file_search / code_interpreter) 은 별 variant.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub(super) enum Tool {
    #[serde(rename = "function")]
    Function {
        name: String,
        description: String,
        parameters: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        strict: Option<bool>,
    },
}

/// `reasoning` 파라미터 — effort + summary 의 opt-in config.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ReasoningConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

// ─── Response body (non-streaming) ───────────────────────────────────

/// `POST /v1/responses` (stream=false) 응답 — 또는 `response.completed` /
/// `response.created` event 의 `response` field.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ResponseObject {
    pub id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub output: Vec<OutputItem>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

/// `output` array 의 한 entry. InputItem 과 *비슷한 모양이지만 별도 enum* —
/// 송신/수신 의 의미 차이 (FunctionCallOutput 은 input 에만 있고 output 에
/// 부재) 흡수.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type")]
pub(super) enum OutputItem {
    #[serde(rename = "message")]
    Message {
        id: String,
        role: String,
        #[serde(default)]
        content: Vec<ContentPart>,
    },
    #[serde(rename = "function_call")]
    FunctionCall {
        id: String,
        call_id: String,
        name: String,
        arguments: String,
    },
    #[serde(rename = "reasoning")]
    Reasoning {
        id: String,
        #[serde(default)]
        summary: Vec<SummaryPart>,
        #[serde(default)]
        encrypted_content: Option<String>,
    },
}

/// `usage` — 응답 안 prompt / output / total token 카운트.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Usage {
    #[serde(rename = "input_tokens", default)]
    pub input_tokens: u32,
    #[serde(rename = "output_tokens", default)]
    pub output_tokens: u32,
    #[serde(rename = "total_tokens", default)]
    pub total_tokens: u32,
}

// ─── Streaming SSE events ────────────────────────────────────────────

/// SSE event 의 한 entry — `type` field 로 분기 (semantic events).
///
/// fug-102 시드 단계 — 모든 event type 을 모델링하지 않고 *fug 가 사용하는*
/// 종류만 시드. 나머지 (refusal / annotations / code_interpreter 등) 는
/// `#[serde(other)]` 또는 향후 task 에서 추가.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type")]
pub(super) enum StreamEvent {
    /// 첫 event — response object 의 초기 상태 (id 추출).
    #[serde(rename = "response.created")]
    ResponseCreated { response: ResponseObject },

    /// 진행 중 — 정보 이벤트, fug 는 yield 부재.
    #[serde(rename = "response.in_progress")]
    ResponseInProgress {},

    /// 새 output item 시작 — text/reasoning/function_call 의 어느 한 종류.
    /// item 안에 *부분 (초기) 상태* 가 들어 있음. function_call 의 name +
    /// call_id 가 본 시점에 결정.
    #[serde(rename = "response.output_item.added")]
    OutputItemAdded { output_index: u32, item: OutputItem },

    /// output item 완료. item 의 *최종* 상태. reasoning 은 본 시점에
    /// summary / encrypted_content 가 완성.
    #[serde(rename = "response.output_item.done")]
    OutputItemDone { output_index: u32, item: OutputItem },

    /// message item 안 content part 시작. fug 는 yield 부재.
    #[serde(rename = "response.content_part.added")]
    ContentPartAdded {},

    /// message item 안 content part 완료. fug 는 yield 부재.
    #[serde(rename = "response.content_part.done")]
    ContentPartDone {},

    /// text token delta — message item 의 text 가 chunk 별로 도착.
    #[serde(rename = "response.output_text.delta")]
    OutputTextDelta {
        item_id: String,
        #[serde(default)]
        output_index: u32,
        delta: String,
    },

    /// text 완료. fug 는 yield 부재.
    #[serde(rename = "response.output_text.done")]
    OutputTextDone {},

    /// function_call arguments 의 streaming chunk.
    #[serde(rename = "response.function_call_arguments.delta")]
    FunctionCallArgumentsDelta {
        item_id: String,
        #[serde(default)]
        output_index: u32,
        delta: String,
    },

    /// function_call arguments 완료. fug 는 yield 부재.
    #[serde(rename = "response.function_call_arguments.done")]
    FunctionCallArgumentsDone {},

    /// 최종 event — response object 의 *완성* 상태 + usage. fug 는 본 시점
    /// 에 Done event 발화 + reasoning items state 를 client 의 store 로
    /// swap.
    #[serde(rename = "response.completed")]
    ResponseCompleted { response: ResponseObject },

    /// 실패 — error message 를 LlmError::Transport 로 변환.
    #[serde(rename = "response.failed")]
    ResponseFailed { response: ResponseObject },

    /// 일반 error event — 상세는 message field.
    #[serde(rename = "error")]
    Error {
        message: String,
        #[serde(default, rename = "code")]
        code: Option<String>,
    },
}

// `ErrorResponse` / `ErrorBody` 는 두 sub-module (responses / chat_completions)
// 공유 — `openai::error` 로 이동 (FUG-103).

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    // ─── Request body serialize ─────────────────────────────────────

    #[rstest]
    fn request_body_serialize_minimal_user_only() {
        // arrange — model + input(user message) 만, 나머지 default.
        let body = CreateResponseRequest {
            model: "o4-mini".into(),
            input: vec![InputItem::Message {
                role: "user".into(),
                content: MessageContent::Text("hi".into()),
            }],
            tools: Vec::new(),
            reasoning: None,
            include: Vec::new(),
            stream: None,
            store: None,
            max_output_tokens: None,
            temperature: None,
            top_p: None,
            parallel_tool_calls: None,
            tool_choice: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — tools / reasoning / include 모두 부재 (skip_serializing_if).
        assert_eq!(
            json!({
                "model": "o4-mini",
                "input": [{"type": "message", "role": "user", "content": "hi"}],
            }),
            value,
        );
    }

    #[rstest]
    fn request_body_serialize_with_tools_and_reasoning() {
        // arrange — tools + reasoning config + include 모두 채움.
        let body = CreateResponseRequest {
            model: "o4-mini".into(),
            input: vec![InputItem::Message {
                role: "user".into(),
                content: MessageContent::Text("search rust".into()),
            }],
            tools: vec![Tool::Function {
                name: "search".into(),
                description: "Web search".into(),
                parameters: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                strict: Some(true),
            }],
            reasoning: Some(ReasoningConfig {
                effort: Some("medium".into()),
                summary: Some("auto".into()),
            }),
            include: vec!["reasoning.encrypted_content".into()],
            stream: Some(true),
            store: Some(false),
            max_output_tokens: Some(4096),
            temperature: None,
            top_p: None,
            parallel_tool_calls: Some(true),
            tool_choice: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — 모든 field 직렬화.
        assert_eq!(
            json!({
                "model": "o4-mini",
                "input": [{"type": "message", "role": "user", "content": "search rust"}],
                "tools": [{
                    "type": "function",
                    "name": "search",
                    "description": "Web search",
                    "parameters": {"type": "object", "properties": {"q": {"type": "string"}}},
                    "strict": true,
                }],
                "reasoning": {"effort": "medium", "summary": "auto"},
                "include": ["reasoning.encrypted_content"],
                "stream": true,
                "store": false,
                "max_output_tokens": 4096,
                "parallel_tool_calls": true,
            }),
            value,
        );
    }

    #[rstest]
    fn request_body_serialize_with_reasoning_items_in_input_round_trip() {
        // FUG-102 — reasoning items round-trip 의 핵심 wire 명제. 이전 응답에서
        // 받은 reasoning item 을 다음 turn 의 input 에 *원본 그대로* 동봉 →
        // stateless multi-turn 에서 reasoning 컨텍스트 복원.
        let body = CreateResponseRequest {
            model: "o4-mini".into(),
            input: vec![
                InputItem::Message {
                    role: "user".into(),
                    content: MessageContent::Text("first".into()),
                },
                InputItem::Reasoning {
                    id: "rs_abc".into(),
                    summary: vec![SummaryPart::SummaryText {
                        text: "thought trace".into(),
                    }],
                    encrypted_content: Some("opaque_blob".into()),
                },
                InputItem::Message {
                    role: "user".into(),
                    content: MessageContent::Text("follow up".into()),
                },
            ],
            tools: Vec::new(),
            reasoning: None,
            include: Vec::new(),
            stream: None,
            store: None,
            max_output_tokens: None,
            temperature: None,
            top_p: None,
            parallel_tool_calls: None,
            tool_choice: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

        // assert — reasoning item 의 type/id/summary/encrypted_content 모두
        // 그대로 동봉.
        assert_eq!(
            json!({
                "model": "o4-mini",
                "input": [
                    {"type": "message", "role": "user", "content": "first"},
                    {
                        "type": "reasoning",
                        "id": "rs_abc",
                        "summary": [{"type": "summary_text", "text": "thought trace"}],
                        "encrypted_content": "opaque_blob",
                    },
                    {"type": "message", "role": "user", "content": "follow up"},
                ],
            }),
            value,
        );
    }

    // ─── Response deserialize ───────────────────────────────────────

    #[rstest]
    fn response_deserialize_output_with_reasoning_text_function_call() {
        // arrange — 응답 output 에 reasoning + message + function_call 세
        // item 이 도착 (실 응답 모양).
        let raw = json!({
            "id": "resp_xyz",
            "status": "completed",
            "output": [
                {
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [{"type": "summary_text", "text": "Let me think..."}],
                    "encrypted_content": "sig_blob",
                },
                {
                    "type": "message",
                    "id": "msg_1",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": "Calling search."}],
                },
                {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "search",
                    "arguments": "{\"q\":\"rust\"}",
                },
            ],
            "usage": {"input_tokens": 25, "output_tokens": 42, "total_tokens": 67},
        });

        // act
        let resp: ResponseObject = serde_json::from_value(raw).expect("deserialize");

        // assert
        assert_eq!("resp_xyz", resp.id);
        assert_eq!(Some("completed".to_string()), resp.status);
        assert_eq!(3, resp.output.len());
        match &resp.output[0] {
            OutputItem::Reasoning {
                id,
                summary,
                encrypted_content,
            } => {
                assert_eq!("rs_1", id);
                assert_eq!(1, summary.len());
                assert_eq!(Some("sig_blob".to_string()), *encrypted_content);
            }
            other => panic!("expected Reasoning, got {other:?}"),
        }
        match &resp.output[1] {
            OutputItem::Message { id, role, content } => {
                assert_eq!("msg_1", id);
                assert_eq!("assistant", role);
                assert_eq!(1, content.len());
                match &content[0] {
                    ContentPart::OutputText { text } => assert_eq!("Calling search.", text),
                    other => panic!("expected OutputText, got {other:?}"),
                }
            }
            other => panic!("expected Message, got {other:?}"),
        }
        match &resp.output[2] {
            OutputItem::FunctionCall {
                id,
                call_id,
                name,
                arguments,
            } => {
                assert_eq!("fc_1", id);
                assert_eq!("call_1", call_id);
                assert_eq!("search", name);
                assert_eq!(r#"{"q":"rust"}"#, arguments);
            }
            other => panic!("expected FunctionCall, got {other:?}"),
        }
        let usage = resp.usage.expect("usage present");
        assert_eq!(25, usage.input_tokens);
        assert_eq!(42, usage.output_tokens);
        assert_eq!(67, usage.total_tokens);
    }

    // ─── Streaming event deserialize ────────────────────────────────

    #[rstest]
    fn stream_event_deserialize_response_created() {
        // arrange — 첫 event. response object 의 초기 상태.
        let raw = json!({
            "type": "response.created",
            "response": {
                "id": "resp_abc",
                "status": "in_progress",
                "output": [],
            },
        });

        // act
        let event: StreamEvent = serde_json::from_value(raw).expect("deserialize");

        // assert
        match event {
            StreamEvent::ResponseCreated { response } => {
                assert_eq!("resp_abc", response.id);
                assert_eq!(Some("in_progress".to_string()), response.status);
            }
            other => panic!("expected ResponseCreated, got {other:?}"),
        }
    }

    #[rstest]
    fn stream_event_deserialize_output_text_delta() {
        // arrange — text token delta. fug 가 Chunk { delta } 로 매핑.
        let raw = json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 1,
            "delta": "Hello",
        });

        // act
        let event: StreamEvent = serde_json::from_value(raw).expect("deserialize");

        // assert
        match event {
            StreamEvent::OutputTextDelta {
                item_id,
                output_index,
                delta,
            } => {
                assert_eq!("msg_1", item_id);
                assert_eq!(1, output_index);
                assert_eq!("Hello", delta);
            }
            other => panic!("expected OutputTextDelta, got {other:?}"),
        }
    }

    #[rstest]
    fn stream_event_deserialize_function_call_arguments_delta() {
        // arrange — function_call arguments 의 streaming chunk.
        let raw = json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_1",
            "output_index": 2,
            "delta": "{\"q\":",
        });

        // act
        let event: StreamEvent = serde_json::from_value(raw).expect("deserialize");

        // assert
        match event {
            StreamEvent::FunctionCallArgumentsDelta { item_id, delta, .. } => {
                assert_eq!("fc_1", item_id);
                assert_eq!("{\"q\":", delta);
            }
            other => panic!("expected FunctionCallArgumentsDelta, got {other:?}"),
        }
    }

    // Error body deserialize 회귀는 `openai::error::tests` 로 이동 (FUG-103).

    // ─── FUG-105 — ContentPart input_image / input_file ─────────────

    #[rstest]
    fn content_part_input_image_serialize_with_detail() {
        // arrange — image_url + detail 둘 다 채움.
        let part = ContentPart::InputImage {
            image_url: "https://example.com/img.png".into(),
            detail: Some("high".into()),
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&part).expect("serialize");

        // assert
        assert_eq!(
            json!({
                "type": "input_image",
                "image_url": "https://example.com/img.png",
                "detail": "high",
            }),
            value,
        );
    }

    #[rstest]
    fn content_part_input_image_serialize_omits_none_detail() {
        // arrange — detail None → skip_serializing_if 가 omit.
        let part = ContentPart::InputImage {
            image_url: "data:image/png;base64,iVBOR".into(),
            detail: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&part).expect("serialize");

        // assert — detail key 부재.
        assert_eq!(
            json!({
                "type": "input_image",
                "image_url": "data:image/png;base64,iVBOR",
            }),
            value,
        );
    }

    #[rstest]
    fn content_part_input_image_deserialize_round_trip() {
        // arrange
        let raw = json!({
            "type": "input_image",
            "image_url": "https://example.com/a.jpg",
            "detail": "low",
        });

        // act
        let part: ContentPart = serde_json::from_value(raw).expect("deserialize");

        // assert
        match part {
            ContentPart::InputImage { image_url, detail } => {
                assert_eq!("https://example.com/a.jpg", image_url);
                assert_eq!(Some("low".to_string()), detail);
            }
            other => panic!("expected InputImage, got {other:?}"),
        }
    }

    #[rstest]
    fn content_part_input_file_serialize_with_file_id() {
        // arrange — file_id reference 만.
        let part = ContentPart::InputFile {
            file_id: Some("file-abc123".into()),
            file_data: None,
            filename: None,
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&part).expect("serialize");

        // assert — file_data / filename omit.
        assert_eq!(
            json!({
                "type": "input_file",
                "file_id": "file-abc123",
            }),
            value,
        );
    }

    #[rstest]
    fn content_part_input_file_serialize_with_inline_data_and_filename() {
        // arrange — inline base64 + filename, file_id 부재.
        let part = ContentPart::InputFile {
            file_id: None,
            file_data: Some("JVBERi0xLjQK".into()),
            filename: Some("doc.pdf".into()),
        };

        // act
        let value: serde_json::Value = serde_json::to_value(&part).expect("serialize");

        // assert — file_id omit.
        assert_eq!(
            json!({
                "type": "input_file",
                "file_data": "JVBERi0xLjQK",
                "filename": "doc.pdf",
            }),
            value,
        );
    }

    #[rstest]
    fn content_part_input_file_deserialize_round_trip() {
        // arrange
        let raw = json!({
            "type": "input_file",
            "file_id": "file-xyz",
        });

        // act
        let part: ContentPart = serde_json::from_value(raw).expect("deserialize");

        // assert
        match part {
            ContentPart::InputFile {
                file_id,
                file_data,
                filename,
            } => {
                assert_eq!(Some("file-xyz".to_string()), file_id);
                assert_eq!(None, file_data);
                assert_eq!(None, filename);
            }
            other => panic!("expected InputFile, got {other:?}"),
        }
    }
}
