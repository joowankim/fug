//! kernel이 보유하는 마지막 turn의 token usage 상태 (FUG-66).
//!
//! Anthropic API는 매 turn마다 전체 transcript를 보내므로 `input_tokens`는
//! "그 turn 시점의 누적 context 크기" 자체다. 따라서 *현재 context 사용량* 신호로는
//! [`TokenUsageState::last_input_tokens`] 하나로 충분하다.
//!
//! 전체 누적 합 (`*_total`)은 보유하지 않는다. ground-truth § 3 *책임 밖: LLM 비용
//! 트래킹* 조항에 따라, driver가 events를 구독해서 자기 쪽에서 누적한다.

use fug_types::Usage;

/// kernel이 보유하는 마지막 turn의 token usage 상태. LLM 응답이 합성될 때 갱신된다.
///
/// 두 필드 모두 `None`이면 아직 LLM 응답이 한 번도 합성되지 않은 초기 상태다.
///
/// # 예시
///
/// ```
/// use fug_kernel::TokenUsageState;
/// use fug_types::Usage;
///
/// let mut state = TokenUsageState::default();
/// assert_eq!(None, state.last_input_tokens);
///
/// state.record(Usage { input_tokens: 100, output_tokens: 42 });
/// assert_eq!(Some(100), state.last_input_tokens);
/// assert_eq!(Some(42), state.last_output_tokens);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenUsageState {
    /// 마지막 turn의 input tokens. `None`이면 LLM 응답이 한 번도 합성되지 않았다.
    pub last_input_tokens: Option<u32>,
    /// 마지막 turn의 output tokens.
    pub last_output_tokens: Option<u32>,
}

impl TokenUsageState {
    /// LLM 응답이 합성된 직후 호출. 마지막 turn 값을 새 usage로 덮어쓴다.
    pub fn record(&mut self, usage: Usage) {
        self.last_input_tokens = Some(usage.input_tokens);
        self.last_output_tokens = Some(usage.output_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_state_has_no_last_tokens() {
        // arrange + act
        let state = TokenUsageState::default();

        // assert — 초기 상태는 두 필드 모두 None.
        assert_eq!(None, state.last_input_tokens);
        assert_eq!(None, state.last_output_tokens);
    }

    #[test]
    fn record_once_sets_last_tokens_to_some() {
        // arrange
        let mut state = TokenUsageState::default();

        // act
        state.record(Usage {
            input_tokens: 100,
            output_tokens: 42,
        });

        // assert — 1회 호출 후 Some(...)으로 채워짐.
        assert_eq!(Some(100), state.last_input_tokens);
        assert_eq!(Some(42), state.last_output_tokens);
    }

    #[test]
    fn record_twice_overwrites_with_latest_values() {
        // arrange
        let mut state = TokenUsageState::default();
        state.record(Usage {
            input_tokens: 100,
            output_tokens: 42,
        });

        // act — 두 번째 turn 값.
        state.record(Usage {
            input_tokens: 250,
            output_tokens: 80,
        });

        // assert — 누적이 아니라 *덮어쓰기*. cumulative한 Anthropic input_tokens 의미와 정합.
        assert_eq!(Some(250), state.last_input_tokens);
        assert_eq!(Some(80), state.last_output_tokens);
    }
}
