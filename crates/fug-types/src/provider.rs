//! Provider 식별자 — LLM adapter 어느 provider 에서 왔는지 표면화.
//!
//! `LlmContent::ReasoningContext { provider_tag, .. }` 가 본 enum 을 들고
//! cross-provider model swap 시 *adapter 별 mismatch 폐기* 의 키로 사용.
//! exhaustive match 강제 — 넷째 provider 진입 시 *모든 호출처* 가 컴파일러로
//! 정정 강제 (ground-truth § 2 정합).

/// 어느 LLM provider 의 adapter 가 발화한 데이터인지 표면화하는 식별자.
///
/// `Custom(String)` / `Unknown` variant 부재 — 명시적 enum 확장으로만 새
/// provider 합류. exhaustive match 강제.
///
/// # 예시
///
/// ```
/// use fug_types::ProviderId;
///
/// let tag = ProviderId::Anthropic;
/// assert_eq!(ProviderId::Anthropic, tag);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProviderId {
    Anthropic,
    Gemini,
    OpenAI,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(ProviderId::Anthropic)]
    #[case(ProviderId::Gemini)]
    #[case(ProviderId::OpenAI)]
    fn provider_id_clone_eq(#[case] tag: ProviderId) {
        // arrange + act
        let cloned = tag;

        // assert
        assert_eq!(tag, cloned);
    }

    #[rstest]
    fn provider_id_distinct_variants_not_equal() {
        // assert
        assert_ne!(ProviderId::Anthropic, ProviderId::Gemini);
        assert_ne!(ProviderId::Gemini, ProviderId::OpenAI);
        assert_ne!(ProviderId::OpenAI, ProviderId::Anthropic);
    }

    #[cfg(feature = "serde")]
    #[rstest]
    #[case(ProviderId::Anthropic, "\"Anthropic\"")]
    #[case(ProviderId::Gemini, "\"Gemini\"")]
    #[case(ProviderId::OpenAI, "\"OpenAI\"")]
    fn provider_id_serde_round_trip(#[case] tag: ProviderId, #[case] expected_json: &str) {
        // act
        let serialized = serde_json::to_string(&tag).expect("serialize");
        let deserialized: ProviderId = serde_json::from_str(&serialized).expect("deserialize");

        // assert
        assert_eq!(expected_json, serialized);
        assert_eq!(tag, deserialized);
    }
}
