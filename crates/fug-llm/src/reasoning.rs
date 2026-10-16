//! Cross-provider `ReasoningContext` 처리의 공통 utility.
//!
//! FUG-101 design 의 *cross-provider model swap 시 자동 폐기* 정책을 담는다.
//! 각 adapter 가 *자기 expected ProviderId* 외 ReasoningContext 를 consume
//! 단계에서 skip — 옛 inline check (FUG-110 Gemini / FUG-111 OpenAI) 를 통합.

use fug_types::{LlmContent, ProviderId};

/// `LlmContent::ReasoningContext { provider_tag, .. }` 중 `provider_tag !=
/// expected` 인 항목을 *consume 단계에서 skip*. 그 외 LlmContent variant 는
/// 그대로 통과.
///
/// FUG-101 design 의 *cross-provider model swap 시 자동 폐기* 정책 — 옛
/// Gemini ReasoningContext 가 OpenAI request 에 도달할 때 (또는 그 반대) 자동
/// drop. 호출자는 `content.into_iter()` 후 본 함수로 wrap 한 다음 `.peekable()`
/// 등으로 chain 가능.
///
/// # 예시
///
/// ```
/// use fug_llm::reasoning::filter_reasoning_context_for;
/// use fug_types::{LlmContent, ProviderId};
///
/// let content = vec![
///     LlmContent::Text { text: "hi".into() },
///     LlmContent::ReasoningContext {
///         provider_tag: ProviderId::OpenAI,
///         opaque_payload: "foreign".into(),
///     },
/// ];
/// let filtered: Vec<_> =
///     filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();
/// assert_eq!(1, filtered.len());
/// assert!(matches!(filtered[0], LlmContent::Text { .. }));
/// ```
pub fn filter_reasoning_context_for<I>(
    iter: I,
    expected: ProviderId,
) -> impl Iterator<Item = LlmContent>
where
    I: Iterator<Item = LlmContent>,
{
    iter.filter(move |c| match c {
        LlmContent::ReasoningContext { provider_tag, .. } => *provider_tag == expected,
        _ => true,
    })
}

#[cfg(test)]
mod tests {
    use fug_types::ToolCallId;
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn same_provider_reasoning_context_passes_through() {
        // arrange
        let content = vec![LlmContent::ReasoningContext {
            provider_tag: ProviderId::Gemini,
            opaque_payload: "sig".into(),
        }];

        // act
        let filtered: Vec<_> =
            filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();

        // assert
        assert_eq!(1, filtered.len());
        assert!(matches!(
            &filtered[0],
            LlmContent::ReasoningContext { provider_tag: ProviderId::Gemini, .. }
        ));
    }

    #[rstest]
    fn foreign_provider_reasoning_context_is_filtered_out() {
        // arrange — Gemini filter 에 OpenAI ReasoningContext 도착.
        let content = vec![LlmContent::ReasoningContext {
            provider_tag: ProviderId::OpenAI,
            opaque_payload: "foreign".into(),
        }];

        // act
        let filtered: Vec<_> =
            filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();

        // assert
        assert!(filtered.is_empty(), "foreign provider ReasoningContext 가 drop");
    }

    #[rstest]
    fn non_reasoning_context_variants_pass_through() {
        // arrange — Text / ToolCall / ReasoningTrace 모두 ProviderId 무관 통과.
        let content = vec![
            LlmContent::Text { text: "hello".into() },
            LlmContent::ToolCall {
                id: ToolCallId("c_1".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            },
            LlmContent::ReasoningTrace {
                text: "thinking".into(),
                signature: None,
            },
        ];

        // act
        let filtered: Vec<_> =
            filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();

        // assert
        assert_eq!(3, filtered.len(), "non-ReasoningContext variants 모두 통과");
    }

    #[rstest]
    fn mixed_sequence_preserves_order_with_only_foreign_dropped() {
        // arrange — Text + Gemini ReasoningContext + Text + OpenAI ReasoningContext
        // + Text 순서. expected = Gemini 면 OpenAI ReasoningContext 만 drop +
        // 나머지 순서 보존.
        let content = vec![
            LlmContent::Text { text: "a".into() },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Gemini,
                opaque_payload: "g_sig".into(),
            },
            LlmContent::Text { text: "b".into() },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: "o_sig".into(),
            },
            LlmContent::Text { text: "c".into() },
        ];

        // act
        let filtered: Vec<_> =
            filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();

        // assert — 4 entry: a, Gemini ctx, b, c (OpenAI ctx drop).
        assert_eq!(4, filtered.len());
        assert!(matches!(&filtered[0], LlmContent::Text { text } if text == "a"));
        assert!(matches!(
            &filtered[1],
            LlmContent::ReasoningContext { provider_tag: ProviderId::Gemini, .. }
        ));
        assert!(matches!(&filtered[2], LlmContent::Text { text } if text == "b"));
        assert!(matches!(&filtered[3], LlmContent::Text { text } if text == "c"));
    }

    #[rstest]
    fn empty_iter_yields_empty_iter() {
        // arrange + act
        let filtered: Vec<_> =
            filter_reasoning_context_for(Vec::<LlmContent>::new().into_iter(), ProviderId::Gemini)
                .collect();

        // assert
        assert!(filtered.is_empty(), "빈 iterator → 빈 통과 (base case)");
    }

    #[rstest]
    fn multiple_foreign_reasoning_contexts_all_dropped_preserving_other_sequence() {
        // arrange — Gemini + OpenAI + Anthropic ReasoningContext + Text. expected =
        // Gemini 면 OpenAI + Anthropic 둘 다 drop.
        let content = vec![
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Gemini,
                opaque_payload: "g".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::OpenAI,
                opaque_payload: "o".into(),
            },
            LlmContent::ReasoningContext {
                provider_tag: ProviderId::Anthropic,
                opaque_payload: "a".into(),
            },
            LlmContent::Text { text: "hi".into() },
        ];

        // act
        let filtered: Vec<_> =
            filter_reasoning_context_for(content.into_iter(), ProviderId::Gemini).collect();

        // assert — 2 entry: Gemini ctx + Text.
        assert_eq!(2, filtered.len());
        assert!(matches!(
            &filtered[0],
            LlmContent::ReasoningContext { provider_tag: ProviderId::Gemini, .. }
        ));
        assert!(matches!(&filtered[1], LlmContent::Text { text } if text == "hi"));
    }
}
