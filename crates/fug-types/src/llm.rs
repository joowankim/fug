//! LLM 경계 데이터 — `LlmRequest` 와 부속 타입.
//!
//! **선택 이유**: typed superset + `#[non_exhaustive]`. provider 별 enum
//! (`LlmRequest::Anthropic(...)`) 은 외부 의존 격리 위반으로 폐기.
//!
//! `content::ContentBlock` 과 의도적 분리 — *LLM 경계 표현* (B2) 과 *transcript
//! 표현* 은 진화 방향이 다를 수 있어 별도 enum 유지.

use crate::ids::ToolCallId;
use crate::provider::ProviderId;
use crate::tool::{ToolResult, ToolSchema};

/// Extended thinking 수준 — provider 별 매핑은 driver `convert_to_llm` 책임.
///
/// `Off` 가 디폴트 (Default derive).
///
/// # 예시
///
/// ```
/// use fug_types::ThinkingLevel;
///
/// let level = ThinkingLevel::Extended { budget_tokens: 4096 };
/// assert!(matches!(level, ThinkingLevel::Extended { .. }));
/// assert_eq!(ThinkingLevel::Off, ThinkingLevel::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ThinkingLevel {
    #[default]
    Off,
    Standard,
    Extended {
        budget_tokens: u32,
    },
}

/// LLM 메시지 content 단편 (assistant 방향).
///
/// `ContentBlock` 과 별도 — LLM 경계의 *전송 모양*. 진화 방향이 다를 수 있어
/// 분리 유지 (예: 향후 cache breakpoint 메타 등 LLM 전송 한정 필드).
///
/// # 예시
///
/// ```
/// use fug_types::LlmContent;
///
/// let content = LlmContent::Text { text: "hi".into() };
/// assert!(matches!(content, LlmContent::Text { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmContent {
    /// plain text 단편.
    Text { text: String },
    /// tool 호출 요청 (assistant 가 발화).
    ToolCall {
        id: ToolCallId,
        name: String,
        arguments: String,
    },
    /// user-visible reasoning trace — extended thinking 의 텍스트 본문 + provider
    /// 가 제공하는 redaction/integrity 마커 (`signature`). Anthropic 의 `thinking`
    /// 블록 + OpenAI o-series 의 `summary` 가 이 역할로 매핑.
    ReasoningTrace {
        text: String,
        signature: Option<String>,
    },
    /// cross-turn reasoning chain 복원용 *opaque restoration token*. 본 variant
    /// 의 `opaque_payload` 는 *provider-specific blob* (Gemini 의
    /// `thoughtSignature`, OpenAI 의 `{id, encrypted_content}` JSON 등) — fug-types
    /// 는 구조를 모르며, *발화한 provider 의 adapter* 만 해석 가능.
    /// `provider_tag` mismatch 시 cross-provider model swap 자리에서 자동 폐기.
    ReasoningContext {
        provider_tag: ProviderId,
        opaque_payload: String,
    },
}

/// LLM 호출의 한 메시지 — 5 variant (4 role).
///
/// `System`/`User`/`UserMultimodal`/`Assistant`/`ToolResult` — `UserMultimodal`
/// 은 *별 role* 이 아닌 *user role 의 멀티모달 변형* (FUG-105). provider 별
/// 직렬화는 driver `convert_to_llm` 결과 직후 단계 (B2 외) 책임.
///
/// `#[non_exhaustive]` *미부착 유지* — 새 variant 추가 시 *모든 adapter 의 match
/// 사이트 컴파일러 강제 갱신* (source-of-truth 단일점). `ContentBlock` 의 동일
/// 결정 정합.
///
/// # 예시
///
/// ```
/// use fug_types::LlmMessage;
///
/// let msg = LlmMessage::User { content: "hi".into() };
/// assert!(matches!(msg, LlmMessage::User { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmMessage {
    /// top-level `system_prompt` 와 별개 — provider 가 message-form system 지원 시.
    System { content: String },
    /// 단순 텍스트 user 입력. 멀티모달은 `UserMultimodal` 으로 발화.
    User { content: String },
    /// FUG-105 — *provider-tagged opaque blob* 으로 표현된 user 멀티모달 입력.
    /// `opaque_payload` 는 *provider-specific JSON blob* — OpenAI 의 경우 wire
    /// `Vec<ContentPart>` 의 JSON serialize (input_text / input_image / input_file
    /// parts). fug-types 는 구조를 모르며 *발화한 provider 의 adapter* 만 해석
    /// 가능. `provider_tag` mismatch 는 cross-provider model swap 자리에서 각
    /// adapter 의 request builder 가 silent drop + warning (FUG-113 정합).
    UserMultimodal {
        provider_tag: ProviderId,
        opaque_payload: String,
    },
    /// text/tool_call/thinking interleaving.
    Assistant { content: Vec<LlmContent> },
    /// assistant 의 `ToolCall` 에 대응하는 결과 (raw JSON details).
    ToolResult(ToolResult<String>),
}

/// LLM 호출 요청 — typed superset.
///
/// `#[non_exhaustive]` — 후속 provider 옵션 (top_p, session_id 등) 추가 비파괴.
/// 현재 필드는 *driver 가 실제로 활용하는 것* 만 시드.
///
/// `max_tokens`/`temperature` 가 `Option` 인 이유: `None` 은 *provider default
/// 위임* 을 의미. `Some(v)` 는 *명시 값*. `thinking` 은 `ThinkingLevel::Off` 가
/// 자체적으로 "비활성" 을 표현하므로 `Option` 불필요.
///
/// 외부 crate 는 struct literal 작성 불가 — `LlmRequest::new(model)` 으로 시작.
///
/// # 예시
///
/// ```
/// use fug_types::{LlmRequest, ThinkingLevel};
///
/// let mut request = LlmRequest::new("claude-opus-4-7");
/// request.system_prompt = Some("You are helpful.".into());
/// request.max_tokens = Some(4096);
/// assert_eq!("claude-opus-4-7", request.model);
/// assert_eq!(ThinkingLevel::Off, request.thinking);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LlmRequest {
    pub model: String,
    pub system_prompt: Option<String>,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolSchema>,
    pub stop_sequences: Vec<String>,
    /// `None` = provider default 위임. `Some(v)` = 명시 값.
    pub max_tokens: Option<u32>,
    /// `None` = provider default 위임. `Some(v)` = 명시 값.
    pub temperature: Option<f32>,
    pub thinking: ThinkingLevel,
}

impl LlmRequest {
    /// `#[non_exhaustive]` 우회 생성자 — `model` 만 필수, 나머지는 디폴트.
    ///
    /// 외부 crate 가 struct literal 못 쓰므로 이 생성자가 유일한 진입점.
    /// 필드는 생성 후 직접 mutate.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system_prompt: None,
            messages: Vec::new(),
            tools: Vec::new(),
            stop_sequences: Vec::new(),
            max_tokens: None,
            temperature: None,
            thinking: ThinkingLevel::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;

    #[fixture]
    fn sample_tool_call_id() -> ToolCallId {
        ToolCallId("c_1".into())
    }

    #[fixture]
    fn sample_tool_call_content(sample_tool_call_id: ToolCallId) -> LlmContent {
        LlmContent::ToolCall {
            id: sample_tool_call_id,
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
        }
    }

    #[fixture]
    fn sample_tool_schema() -> ToolSchema {
        ToolSchema {
            name: "n".into(),
            description: "d".into(),
            input_schema: "{}".into(),
        }
    }

    #[rstest]
    fn thinking_level_default_is_off() {
        // act + assert
        assert_eq!(ThinkingLevel::Off, ThinkingLevel::default());
    }

    #[rstest]
    fn thinking_level_extended_carries_budget() {
        // arrange
        let level = ThinkingLevel::Extended {
            budget_tokens: 2048,
        };

        // act + assert
        match level {
            ThinkingLevel::Extended { budget_tokens } => assert_eq!(2048, budget_tokens),
            _ => panic!("expected Extended"),
        }
    }

    #[rstest]
    fn llm_content_tool_call_full_equality(sample_tool_call_content: LlmContent) {
        // arrange
        let expected = sample_tool_call_content.clone();

        // act
        let actual = sample_tool_call_content;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_message_assistant_preserves_content_interleaving(sample_tool_call_content: LlmContent) {
        // arrange
        let content = vec![
            LlmContent::Text { text: "a".into() },
            sample_tool_call_content,
        ];
        let expected = LlmMessage::Assistant {
            content: content.clone(),
        };

        // act
        let actual = LlmMessage::Assistant { content };

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_message_user_multimodal_preserves_provider_tag_and_payload() {
        // FUG-105 — UserMultimodal variant 의 PartialEq/Clone 보존.
        // arrange
        let expected = LlmMessage::UserMultimodal {
            provider_tag: ProviderId::OpenAI,
            opaque_payload: r#"[{"type":"input_text","text":"hi"}]"#.into(),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
        match actual {
            LlmMessage::UserMultimodal {
                provider_tag,
                opaque_payload,
            } => {
                assert_eq!(ProviderId::OpenAI, provider_tag);
                assert_eq!(r#"[{"type":"input_text","text":"hi"}]"#, opaque_payload);
            }
            other => panic!("expected UserMultimodal, got {other:?}"),
        }
    }

    #[rstest]
    fn llm_message_tool_result_full_equality(sample_tool_call_id: ToolCallId) {
        // arrange
        let expected = LlmMessage::ToolResult(ToolResult {
            call_id: sample_tool_call_id,
            details: r#"{"ok":true}"#.into(),
            is_error: false,
        });

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_request_new_initializes_with_default_thinking_off() {
        // arrange
        let expected = LlmRequest {
            model: "claude-opus-4-7".into(),
            system_prompt: None,
            messages: Vec::new(),
            tools: Vec::new(),
            stop_sequences: Vec::new(),
            max_tokens: None,
            temperature: None,
            thinking: ThinkingLevel::Off,
        };

        // act
        let actual = LlmRequest::new("claude-opus-4-7");

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn llm_request_full_equality_after_field_mutation(sample_tool_schema: ToolSchema) {
        // arrange
        let expected = LlmRequest {
            model: "m".into(),
            system_prompt: Some("sys".into()),
            messages: vec![LlmMessage::User {
                content: "u".into(),
            }],
            tools: vec![sample_tool_schema.clone()],
            stop_sequences: vec!["END".into()],
            max_tokens: Some(1024),
            temperature: Some(0.7),
            thinking: ThinkingLevel::Standard,
        };

        // act — non_exhaustive 외부 진입 패턴 (new + mutate)
        let mut actual = LlmRequest::new("m");
        actual.system_prompt = Some("sys".into());
        actual.messages.push(LlmMessage::User {
            content: "u".into(),
        });
        actual.tools.push(sample_tool_schema);
        actual.stop_sequences.push("END".into());
        actual.max_tokens = Some(1024);
        actual.temperature = Some(0.7);
        actual.thinking = ThinkingLevel::Standard;

        // assert
        assert_eq!(expected, actual);
    }
}
