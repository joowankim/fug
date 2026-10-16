//! `PersistErrorHandler` — `Persister::save` 실패 알림 hook.
//!
//! η-2c (FUG-31) 에서 chat-mode 의 crate-private `persist_error` 로 진입했다가
//! θ-2a (FUG-34) 에서 fug-kernel 으로 흡수 — task-mode 가 *두 번째 호출자*
//! 등장이 추출 정당화 trigger. *chat / task loop 공유 source of truth*.
//!
//! loop 측 routing task 가 *commit save 실패* 발견 시 본 trait 의 `handle` 호출 +
//! *루프 진행 계속* (silent continue) — ground-truth § 6 errors-as-data 정합 (save
//! 실패는 *데이터*, 루프 차단 0).
//!
//! 본 module 의 표면 3 entry:
//! - `PersistErrorHandler` (trait) — 1 method `handle(&error)`.
//! - `EprintlnHandler` (default impl) — stderr 1 line, dep 0.
//! - `default_handler() -> Arc<dyn PersistErrorHandler>` — builder default 자리.
//!
//! 향후 진입점:
//! - **structured log** — `tracing::warn!` impl 새 struct 1개 (workspace dep
//!   `tracing` 추가만, 호출자 변경 0).
//! - **loop 별 event broadcast** — chat 의 `ChatEvent::PersistError` / task 의
//!   `TaskEvent::PersistError` 자리. loop 별 *broadcast tx 보유한 wrapper impl*
//!   1개로 진입 (fug-loop sub-module 안 자리).

use std::error::Error;
use std::sync::Arc;

/// Persister save 실패 시 호출되는 *알림 hook*.
///
/// 단 1 method (`handle`) — error reference 받고 *비동기 아닌 sync* 반환.
/// routing task 의 commits arm 안 *non-blocking* 자리 (`tracing::warn!` 같은
/// 호출이 sync 인 점과 정합).
///
/// # Required practice — `handle` 은 panic-free
///
/// 본 trait impl 의 `handle` 메서드는 *panic 하지 말아야 함*. routing task 가
/// `catch_unwind` 안 함 → handle panic 시 *routing task 전체* 죽음 → kernel
/// events / outcomes forward 중단. ground-truth § 6 errors-as-data 의 *panic =
/// programmer error* 정합.
pub trait PersistErrorHandler: Send + Sync {
    /// save 실패 시 routing task 가 호출.
    fn handle(&self, error: &(dyn Error + Send + Sync));
}

/// Default handler — `eprintln!` 로 stderr 1 line. dep 0.
///
/// 메시지 형식: `"persister save failed: {error}"`. loop-specific prefix
/// (예: η-2c 의 `"[chat-mode] ..."`) *부재* — fug-kernel 안 *어느 loop 인지
/// 표시 의미 0*, 공유 표면의 *단순성* 우선. loop 별 표시 필요 시 *그 loop 의
/// wrapper impl* 자리.
///
/// # 예시
///
/// ```
/// use fug_kernel::{EprintlnHandler, PersistErrorHandler};
///
/// let handler = EprintlnHandler;
/// let err: Box<dyn std::error::Error + Send + Sync> = "disk full".into();
/// handler.handle(&*err);
/// // → stderr: "persister save failed: disk full"
/// ```
pub struct EprintlnHandler;

impl PersistErrorHandler for EprintlnHandler {
    fn handle(&self, error: &(dyn Error + Send + Sync)) {
        eprintln!("persister save failed: {error}");
    }
}

/// builder default — `Arc::new(EprintlnHandler)`. mode 의 builder 가 호출자.
///
/// `pub` (η-2c 의 `pub(crate)` 와 차이) — fug-kernel 외부 사용자 (chat-loop +
/// task-loop + 미래 사용자 mode) 가 builder default 자리에서 호출.
pub fn default_handler() -> Arc<dyn PersistErrorHandler> {
    Arc::new(EprintlnHandler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct DummyError(&'static str);

    impl std::fmt::Display for DummyError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for DummyError {}

    #[test]
    fn eprintln_handler_handle_is_panic_free() {
        // arrange + act — *호출 자체 panic 없음* 만 검증.
        let handler = EprintlnHandler;
        let err = DummyError("test message");
        handler.handle(&err);

        // assert — 도달 = panic 없음.
    }

    #[test]
    fn default_handler_returns_arc_dyn_handler_callable() {
        // arrange + act — Arc<dyn PersistErrorHandler> 반환 + 호출 가능.
        let handler = default_handler();
        let err = DummyError("test");
        handler.handle(&err);

        // assert — 도달 = type + dispatch 모두 OK.
    }

    /// `PersistErrorHandler` 가 dyn-compatible — `Arc<dyn ...>` 보유 보장.
    fn assert_handler_dyn_compatible(_h: &dyn PersistErrorHandler) {}

    #[test]
    fn persist_error_handler_is_dyn_compatible() {
        // arrange
        let handler = EprintlnHandler;

        // act
        assert_handler_dyn_compatible(&handler);

        // assert — 컴파일 통과 자체가 검증.
    }
}
