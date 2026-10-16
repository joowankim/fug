//! Generation/thinking config 직렬화 회귀.

use rstest::rstest;
use serde_json::json;

use crate::gemini::wire::config::{GenerationConfig, ThinkingConfig};
use crate::gemini::wire::request::{Content, GenerateContentRequest, Part};

#[rstest]
fn generation_config_with_thinking_config_serializes_camel_case() {
    // arrange — FUG-82 D7-7 회귀: `thinkingConfig: { thinkingBudget: 0 }`
    // 의 정확한 camelCase 직렬화 + `skip_serializing_if` 동작 (다른 필드
    // None 부재).
    let body = GenerateContentRequest {
        contents: vec![Content {
            role: Some("user".into()),
            parts: vec![Part::Text { text: "hi".into(), thought_signature: None }],
        }],
        system_instruction: None,
        tools: Vec::new(),
        generation_config: Some(GenerationConfig {
            max_output_tokens: None,
            temperature: None,
            stop_sequences: Vec::new(),
            thinking_config: Some(ThinkingConfig {
                thinking_budget: Some(0),
            }),
        }),
    };

    // act
    let value: serde_json::Value = serde_json::to_value(&body).expect("serialize");

    // assert — `thinkingConfig.thinkingBudget` camelCase + 다른 필드 부재.
    assert_eq!(
        json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "generationConfig": {
                "thinkingConfig": {"thinkingBudget": 0},
            },
        }),
        value,
    );
}
