//! `CompactingBehavior` — `ChatBehavior::transform_context` 의 *최소 demonstration*
//! 정책 (η-2c).
//!
//! η-2b 의 `ChatBehavior` slot 위에 박힘. `transcript[len - keep_last..]` 만
//! LLM 에 전송 — *키프-라스트-N 슬라이딩 윈도우*.
//!
//! ## scope 제한 (FUG-38 doctrine 정합)
//!
//! 진짜 *compaction algorithm* (semantic summarization, token-budget,
//! sliding-window with overlap 등) 은 *Floor 3 외부 / fug 안 자리 없음*. 본
//! struct 는 *η-2b ChatBehavior slot 동작 demonstration + 사용자 자작 정책의
//! 진입점* 으로 ship.
//!
//! 외부 application (Claude Code / IDE plugin / 사용자 자작) 이 *진짜* compaction
//! 정책 (e.g., `summarize_with_llm(...)`) 을 *자기 ChatBehavior impl* 로 작성 —
//! `transform_context` 본 위에 박힘.

use async_trait::async_trait;
use fug_kernel::HookCtx;
use fug_types::{AgentMessage, Committed, CustomMsg};

use crate::chat::behavior::ChatBehavior;

/// transcript 의 마지막 `keep_last` 메시지만 LLM 에 전송하는 *minimal* 정책.
///
/// `keep_last == 0` 이면 *empty transcript* — LLM provider 가 *empty input*
/// 에러 가능. 권장 `keep_last ≥ 1`. validation 없음 (의도적).
///
/// # 예시
///
/// ```
/// use fug_loop::chat::{ChatBehavior, CompactingBehavior};
/// use fug_kernel::HookCtx;
/// use fug_types::{AgentMessage, NoCustom, Partial};
/// use tokio_util::sync::CancellationToken;
///
/// # async fn flow() {
/// let behavior = CompactingBehavior { keep_last: 2 };
/// let cancel = CancellationToken::new();
/// let ctx = HookCtx::new(&cancel);
///
/// let m1 = Partial(AgentMessage::<NoCustom>::User("first".into())).commit();
/// let m2 = Partial(AgentMessage::<NoCustom>::User("second".into())).commit();
/// let m3 = Partial(AgentMessage::<NoCustom>::User("third".into())).commit();
/// let transcript = vec![m1, m2.clone(), m3.clone()];
///
/// let kept = behavior.transform_context(&transcript, &ctx).await;
/// assert_eq!(vec![m2, m3], kept);
/// # }
/// ```
pub struct CompactingBehavior {
    /// transcript 끝에서부터 유지할 메시지 수. `0` 은 *empty* — 권장 안 함.
    pub keep_last: usize,
}

#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for CompactingBehavior {
    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        let start = transcript.len().saturating_sub(self.keep_last);
        transcript[start..].to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fug_types::{NoCustom, Partial};
    use rstest::{fixture, rstest};
    use tokio_util::sync::CancellationToken;

    #[fixture]
    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    fn make_transcript(n: usize) -> Vec<Committed<AgentMessage<NoCustom>>> {
        (0..n)
            .map(|i| Partial(AgentMessage::<NoCustom>::User(format!("msg_{i}"))).commit())
            .collect()
    }

    #[rstest]
    #[tokio::test]
    async fn keep_last_smaller_than_transcript_truncates_to_tail(cancel: CancellationToken) {
        // arrange — 5 메시지 + keep_last 2.
        let behavior = CompactingBehavior { keep_last: 2 };
        let ctx = HookCtx::new(&cancel);
        let transcript = make_transcript(5);
        let expected = transcript[3..].to_vec();

        // act
        let kept = behavior.transform_context(&transcript, &ctx).await;

        // assert — 마지막 2개만 남음.
        assert_eq!(expected, kept);
    }

    #[rstest]
    #[tokio::test]
    async fn keep_last_larger_than_transcript_returns_all(cancel: CancellationToken) {
        // arrange — 2 메시지 + keep_last 5.
        let behavior = CompactingBehavior { keep_last: 5 };
        let ctx = HookCtx::new(&cancel);
        let transcript = make_transcript(2);

        // act
        let kept = behavior.transform_context(&transcript, &ctx).await;

        // assert — saturating_sub 으로 *전체 보존*.
        assert_eq!(transcript, kept);
    }

    #[rstest]
    #[tokio::test]
    async fn keep_last_equal_to_transcript_returns_all(cancel: CancellationToken) {
        // arrange — 3 메시지 + keep_last 3.
        let behavior = CompactingBehavior { keep_last: 3 };
        let ctx = HookCtx::new(&cancel);
        let transcript = make_transcript(3);

        // act
        let kept = behavior.transform_context(&transcript, &ctx).await;

        // assert
        assert_eq!(transcript, kept);
    }

    #[rstest]
    #[tokio::test]
    async fn keep_last_zero_returns_empty(cancel: CancellationToken) {
        // arrange — 3 메시지 + keep_last 0 (edge — 비권장).
        let behavior = CompactingBehavior { keep_last: 0 };
        let ctx = HookCtx::new(&cancel);
        let transcript = make_transcript(3);

        // act
        let kept = behavior.transform_context(&transcript, &ctx).await;

        // assert — *empty*. validation 없음 (의도적).
        assert!(kept.is_empty());
    }

    #[rstest]
    #[tokio::test]
    async fn empty_transcript_returns_empty(cancel: CancellationToken) {
        // arrange — empty + keep_last 2.
        let behavior = CompactingBehavior { keep_last: 2 };
        let ctx = HookCtx::new(&cancel);
        let transcript: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let kept = behavior.transform_context(&transcript, &ctx).await;

        // assert
        assert!(kept.is_empty());
    }
}
