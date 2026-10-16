//! Request body 직렬화 + round-trip 회귀.

use rstest::rstest;
use serde_json::json;

use crate::gemini::wire::config::GenerationConfig;
use crate::gemini::wire::request::{
    Content, FunctionCall, FunctionDeclaration, FunctionResponse, GenerateContentRequest, Part, Tool,
};

// ─── Request body serialize ─────────────────────────────────────

#[rstest]
fn request_body_serialize_minimal_user_only() {
    // arrange — 1 user message, 나머지 default.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("user".into()),
            parts: vec![Part::Text { text: "hi".into(), thought_signature: None }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — systemInstruction / tools / generationConfig 모두 부재
    // (skip_serializing_if 동작). model 필드 자체가 wire 모양에 없음
    // (URL path 에 들어감).
    assert_eq!(
        json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_with_system_instruction_and_generation_config() {
    // arrange
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("user".into()),
            parts: vec![Part::Text { text: "hi".into(), thought_signature: None }],
        }],
        system_instruction: Some(Content {
            role: None,
            parts: vec![Part::Text {
                text: "You are concise.".into(),
                thought_signature: None,
            }],
        }),
        tools: Vec::new(),
        generation_config: Some(GenerationConfig {
            max_output_tokens: Some(2048),
            // f32 → JSON 변환은 정밀도 손실 가능 — 0.5 (= 2^-1) 사용해
            // round-trip 정합.
            temperature: Some(0.5),
            stop_sequences: vec!["END".into()],
            thinking_config: None,
        }),
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — camelCase field 이름 + systemInstruction 의 role 부재
    // (skip_serializing_if).
    assert_eq!(
        json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "systemInstruction": {"parts": [{"text": "You are concise."}]},
            "generationConfig": {
                "maxOutputTokens": 2048,
                "temperature": 0.5,
                "stopSequences": ["END"],
            },
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_with_tools_wraps_function_declarations() {
    // arrange — Gemini wrapper 구조 — tools[] 안에 functionDeclarations[]
    // 배열 묶음.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("user".into()),
            parts: vec![Part::Text { text: "search rust".into(), thought_signature: None }],
        }],
        system_instruction: None,
        tools: vec![Tool {
            function_declarations: vec![
                FunctionDeclaration {
                    name: "search".into(),
                    description: "Web search".into(),
                    parameters: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                },
                FunctionDeclaration {
                    name: "calc".into(),
                    description: "Arithmetic".into(),
                    parameters: json!({"type": "object"}),
                },
            ],
        }],
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert
    assert_eq!(
        json!({
            "contents": [{"role": "user", "parts": [{"text": "search rust"}]}],
            "tools": [{
                "functionDeclarations": [
                    {
                        "name": "search",
                        "description": "Web search",
                        "parameters": {"type": "object", "properties": {"q": {"type": "string"}}},
                    },
                    {
                        "name": "calc",
                        "description": "Arithmetic",
                        "parameters": {"type": "object"},
                    },
                ],
            }],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_model_turn_with_function_call_and_user_function_response() {
    // arrange — assistant turn (role=model) 에서 functionCall part,
    // 다음 user turn 에서 functionResponse part 회신. id 필드 1:1 매칭.
    let body = GenerateContentRequest {
        contents: vec![
            Content {
                role: Some("user".into()),
                parts: vec![Part::Text { text: "search rust".into(), thought_signature: None }],
            },
            Content {
                role: Some("model".into()),
                parts: vec![Part::FunctionCall {
                    function_call: FunctionCall {
                        id: Some("call_01".into()),
                        name: "search".into(),
                        args: json!({"q": "rust"}),
                    },
                    thought_signature: None,
                }],
            },
            Content {
                role: Some("user".into()),
                parts: vec![Part::FunctionResponse {
                    function_response: FunctionResponse {
                        id: Some("call_01".into()),
                        name: "search".into(),
                        response: json!({"output": "ok"}),
                    },
                }],
            },
        ],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert
    assert_eq!(
        json!({
            "contents": [
                {"role": "user", "parts": [{"text": "search rust"}]},
                {"role": "model", "parts": [{"functionCall": {"id": "call_01", "name": "search", "args": {"q": "rust"}}}]},
                {"role": "user", "parts": [{"functionResponse": {"id": "call_01", "name": "search", "response": {"output": "ok"}}}]},
            ],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_function_call_without_id_omits_field() {
    // arrange — 구버전 응답 형식 (id 부재). FunctionCall.id None → 필드 부재.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("model".into()),
            parts: vec![Part::FunctionCall {
                function_call: FunctionCall {
                    id: None,
                    name: "search".into(),
                    args: json!({}),
                },
                thought_signature: None,
            }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — functionCall 안에 "id" 필드 부재.
    assert_eq!(
        json!({
            "contents": [{
                "role": "model",
                "parts": [{"functionCall": {"name": "search", "args": {}}}],
            }],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_function_call_with_thought_signature_includes_sibling() {
    // FUG-98 — Part::FunctionCall.thought_signature 가 Some 일 때 wire
    // 에서 sibling field 로 직렬화. functionCall 안 nested 부재.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("model".into()),
            parts: vec![Part::FunctionCall {
                function_call: FunctionCall {
                    id: Some("call_01".into()),
                    name: "search".into(),
                    args: json!({"q": "rust"}),
                },
                thought_signature: Some("sig_xyz".into()),
            }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — thoughtSignature 가 functionCall 의 sibling (Part 안).
    assert_eq!(
        json!({
            "contents": [{
                "role": "model",
                "parts": [{
                    "functionCall": {
                        "id": "call_01",
                        "name": "search",
                        "args": {"q": "rust"},
                    },
                    "thoughtSignature": "sig_xyz",
                }],
            }],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_function_call_without_thought_signature_omits_sibling() {
    // FUG-98 — Part::FunctionCall.thought_signature None 일 때 wire 에서
    // sibling field 부재 (`skip_serializing_if` 동작). gemini-2.5 호환
    // 무손 + 우연한 빈 sig leak 차단.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("model".into()),
            parts: vec![Part::FunctionCall {
                function_call: FunctionCall {
                    id: Some("call_01".into()),
                    name: "search".into(),
                    args: json!({}),
                },
                thought_signature: None,
            }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — Part 객체 안 thoughtSignature key 부재.
    assert_eq!(
        json!({
            "contents": [{
                "role": "model",
                "parts": [{
                    "functionCall": {
                        "id": "call_01",
                        "name": "search",
                        "args": {},
                    },
                }],
            }],
        }),
        value,
    );
}

// ─── FUG-99: text part 의 thoughtSignature serialize ──────────────

#[rstest]
fn request_body_serialize_text_with_thought_signature_includes_sibling() {
    // FUG-99 — Part::Text.thought_signature 가 Some 일 때 wire 에 sibling
    // field 로 직렬화. text field 와 sibling 으로 thoughtSignature 가 같은
    // Part 객체 안에 위치.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("model".into()),
            parts: vec![Part::Text {
                text: "Reasoned answer.".into(),
                thought_signature: Some("sig_text_xyz".into()),
            }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — thoughtSignature 가 text 의 sibling.
    assert_eq!(
        json!({
            "contents": [{
                "role": "model",
                "parts": [{
                    "text": "Reasoned answer.",
                    "thoughtSignature": "sig_text_xyz",
                }],
            }],
        }),
        value,
    );
}

#[rstest]
fn request_body_serialize_text_without_thought_signature_omits_sibling() {
    // FUG-99 — Part::Text.thought_signature 가 None 일 때 wire 에 field
    // 부재 (skip_serializing_if 동작). gemini-2.5 호환 무손 + 우연한 빈 sig
    // leak 차단.
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("user".into()),
            parts: vec![Part::Text {
                text: "Plain user text.".into(),
                thought_signature: None,
            }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: None,
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — Part 객체 안 thoughtSignature key 부재.
    assert_eq!(
        json!({
            "contents": [{
                "role": "user",
                "parts": [{"text": "Plain user text."}],
            }],
        }),
        value,
    );
}

// ─── Round-trip ─────────────────────────────────────────────────

#[rstest]
fn part_function_call_round_trip_preserves_args() {
    // arrange — nested args object 가 round-trip 보존.
    let original = Part::FunctionCall {
        function_call: FunctionCall {
            id: Some("c_1".into()),
            name: "edit".into(),
            args: json!({"path": "/tmp/x", "ops": [{"replace": ["a", "b"]}]}),
        },
        thought_signature: None,
    };

    // act
    let value = serde_json::to_value(&original).expect("serialize");
    let actual: Part = serde_json::from_value(value).expect("deserialize");

    // assert
    assert_eq!(original, actual);
}

#[rstest]
fn content_round_trip_with_mixed_parts() {
    // arrange — 한 Content 안 text + functionCall part 혼합.
    let original = Content {
        role: Some("model".into()),
        parts: vec![
            Part::Text { text: "Here's the call:".into(), thought_signature: None },
            Part::FunctionCall {
                function_call: FunctionCall {
                    id: None,
                    name: "search".into(),
                    args: json!({}),
                },
                thought_signature: None,
            },
        ],
    };

    // act
    let value = serde_json::to_value(&original).expect("serialize");
    let actual: Content = serde_json::from_value(value).expect("deserialize");

    // assert
    assert_eq!(original, actual);
}
