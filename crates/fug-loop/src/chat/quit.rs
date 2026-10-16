//! `QuitBehavior` — `ChatBehavior::should_stop` 슬롯의 *minimal reference impl*
//! (η-2d).
//!
//! η-2b 가 도입한 `ChatBehavior` 4 슬롯 중 `should_stop` 자리에 박힌 데모 —
//! η-2c 의 `CompactingBehavior` 가 `transform_context` 자리에 박힌 것과 *동등
//! 패턴*. slash command `/quit` 의 Application ↔ mode 인터페이스 진입점.
//!
//! ## scope 제한 (FUG-38 doctrine 정합)
//!
//! `/quit` 의 *진짜 UX 정책* (확인 prompt / pending tool wait / dirty state
//! warning 등) 은 Application 책임. 본 모듈은 *should_stop 슬롯 동작
//! demonstration + 사용자 자작 정책 진입점*.
//!
//! 외부 application (Claude Code / IDE plugin / 사용자 자작) 이 *진짜* quit UX
//! 를 *자기 layer* 에서 구현하면서 본 struct 의 `(behavior, handle)` pair 를
//! *flag 전달 패턴* 으로 활용.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use fug_kernel::HookCtx;
use fug_types::CustomMsg;

use crate::chat::behavior::ChatBehavior;

/// `ChatBehavior::should_stop` 슬롯의 *minimal reference impl* — slash command
/// `/quit` 데모.
///
/// `QuitHandle::request_quit()` 호출 시 *다음 turn 종료 시점* 의 kernel B8
/// (`check_should_stop`) 가 `Stop::StopAfterTurn` (Hard) emit. 호출 즉시 stop
/// 아님 — *turn boundary 보장* (chat-loop 의 I5 invariant 정합).
///
/// # 예시
///
/// ```rust,no_run
/// use fug_loop::chat::{IdleChat, QuitBehavior};
/// use fug_kernel::EmptyLlm;
/// use fug_types::NoCustom;
///
/// # async fn flow() {
/// let (behavior, handle) = QuitBehavior::new();
/// let idle: IdleChat<NoCustom> = IdleChat::builder()
///     .llm(EmptyLlm)
///     .behavior(behavior)
///     .build()
///     .await;
/// let active = idle.start_with_text("hello").await;
///
/// // Application 측에서 사용자가 /quit 입력 시:
/// handle.request_quit();
///
/// let (_outcome, _idle) = active.outcome().await;
/// # }
/// ```
pub struct QuitBehavior {
    flag: Arc<AtomicBool>,
}

/// `QuitBehavior` 의 Application 측 핸들 — `request_quit()` 호출 시 *다음 turn
/// 종료 시점* 의 `should_stop` 가 `true`. `Clone` 가능 — Application 의 여러
/// 자리 (UI 측 명령 처리, signal handler 등) 에서 동일 flag 공유.
#[derive(Clone)]
pub struct QuitHandle {
    flag: Arc<AtomicBool>,
}

impl QuitBehavior {
    /// `(QuitBehavior, QuitHandle)` 쌍 생성. `tokio::sync::mpsc::channel()` 의
    /// `(sender, receiver)` 와 동등 패턴 — `behavior` 는 builder 의
    /// `.behavior(...)` 에 전달, `handle` 은 Application 측 보관.
    #[must_use]
    pub fn new() -> (Self, QuitHandle) {
        let flag = Arc::new(AtomicBool::new(false));
        (
            Self { flag: flag.clone() },
            QuitHandle { flag },
        )
    }
}

impl QuitHandle {
    /// quit flag set — 다음 turn 종료 시점 `should_stop` 가 `true` 반환 → kernel
    /// B8 가 `Stop::StopAfterTurn` (Hard) emit. 호출 즉시 stop 아님 — *turn
    /// boundary 보장* (chat-loop 의 I5 invariant 정합).
    ///
    /// `Ordering::Relaxed` — flag 가 *동반 메모리 없는 단일 boolean*. writer
    /// (Application thread) 와 reader (kernel actor task) 가 *cross-thread*
    /// 이지만, 이 flag 는 *다른 데이터와의 happens-before 동반 없음* + *1-turn
    /// 지연 관찰 OK* (turn boundary 의미 자체). 멱등 — 여러 번 호출해도
    /// 동일 효과.
    pub fn request_quit(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}

#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for QuitBehavior {
    async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};
    use tokio_util::sync::CancellationToken;

    use fug_types::NoCustom;

    use super::*;

    #[fixture]
    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    #[rstest]
    #[tokio::test]
    async fn quit_behavior_default_should_stop_returns_false(cancel: CancellationToken) {
        // arrange — QuitBehavior::new() 직후 (request_quit 미호출).
        let (behavior, _handle) = QuitBehavior::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let stop =
            <QuitBehavior as ChatBehavior<NoCustom>>::should_stop(&behavior, &ctx).await;

        // assert — flag 초기값 false → kernel B8 자연 진행.
        assert!(!stop);
    }

    #[rstest]
    #[tokio::test]
    async fn quit_behavior_after_request_quit_returns_true(cancel: CancellationToken) {
        // arrange
        let (behavior, handle) = QuitBehavior::new();
        let ctx = HookCtx::new(&cancel);

        // act — Application 측 trigger.
        handle.request_quit();
        let stop =
            <QuitBehavior as ChatBehavior<NoCustom>>::should_stop(&behavior, &ctx).await;

        // assert — flag set → kernel B8 가 Stop::StopAfterTurn emit (다음 turn).
        assert!(stop);
    }

    #[rstest]
    #[tokio::test]
    async fn quit_handle_clone_shares_flag(cancel: CancellationToken) {
        // arrange — handle clone — Application 의 여러 자리 공유 시나리오.
        let (behavior, handle) = QuitBehavior::new();
        let cloned_handle = handle.clone();
        let ctx = HookCtx::new(&cancel);

        // act — clone 측에서 request_quit 호출.
        cloned_handle.request_quit();
        let stop =
            <QuitBehavior as ChatBehavior<NoCustom>>::should_stop(&behavior, &ctx).await;

        // assert — 원본 handle / clone handle / behavior 모두 동일 Arc 공유.
        assert!(stop);
    }
}
