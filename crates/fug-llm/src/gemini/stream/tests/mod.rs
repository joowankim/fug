//! `stream::translate` 회귀 — 책임별 sub-module.
//!
//! - `state` — MessageStart 합성 + 빈 candidate / parts 부재 chunk + multi-event 한 chunk.
//! - `parts` — text chunk, functionCall chunk, thoughtSignature 외부 표면화,
//!   functionResponse silent skip.
//! - `done` — stop_reason 매핑, usageMetadata 단독 chunk, Done 멱등성, FUG-82 D8.
//!
//! 본 `mod.rs` 는 공용 fixture 만 보유 — chunk builder + state factory.

use crate::gemini::wire::{
    Candidate, Content, FunctionCall, GenerateContentResponse, Part, UsageMetadata,
};

use super::StreamState;

mod done;
mod parts;
mod state;

pub(super) fn fresh_state() -> StreamState {
    StreamState::default()
}

pub(super) fn text_chunk(text: &str, response_id: Option<&str>) -> GenerateContentResponse {
    GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![Part::Text {
                    text: text.into(),
                    thought_signature: None,
                }],
            },
            finish_reason: None,
            index: Some(0),
        }],
        usage_metadata: None,
        response_id: response_id.map(Into::into),
    }
}

pub(super) fn text_chunk_with_signature(
    text: &str,
    thought_signature: Option<&str>,
) -> GenerateContentResponse {
    GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![Part::Text {
                    text: text.into(),
                    thought_signature: thought_signature.map(Into::into),
                }],
            },
            finish_reason: None,
            index: Some(0),
        }],
        usage_metadata: None,
        response_id: None,
    }
}

pub(super) fn final_chunk(
    finish_reason: Option<&str>,
    usage: Option<UsageMetadata>,
) -> GenerateContentResponse {
    GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: Vec::new(),
            },
            finish_reason: finish_reason.map(Into::into),
            index: Some(0),
        }],
        usage_metadata: usage,
        response_id: None,
    }
}

pub(super) fn function_call_chunk(
    id: Option<&str>,
    name: &str,
    args: serde_json::Value,
) -> GenerateContentResponse {
    function_call_chunk_with_signature(id, name, args, None)
}

pub(super) fn function_call_chunk_with_signature(
    id: Option<&str>,
    name: &str,
    args: serde_json::Value,
    thought_signature: Option<&str>,
) -> GenerateContentResponse {
    GenerateContentResponse {
        candidates: vec![Candidate {
            content: Content {
                role: Some("model".into()),
                parts: vec![Part::FunctionCall {
                    function_call: FunctionCall {
                        id: id.map(Into::into),
                        name: name.into(),
                        args,
                    },
                    thought_signature: thought_signature.map(Into::into),
                }],
            },
            finish_reason: None,
            index: Some(0),
        }],
        usage_metadata: None,
        response_id: None,
    }
}

pub(super) fn usage(prompt: u32, candidates: u32, total: u32) -> UsageMetadata {
    UsageMetadata {
        prompt_token_count: prompt,
        candidates_token_count: candidates,
        total_token_count: total,
    }
}
