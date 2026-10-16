//! `Clock` port — wall-clock `now()` 만 추상화.
//!
//! sleep/timeout 은 `tokio::time::*` 직접 사용. tokio 가
//! `#[tokio::test(start_paused = true)]` + `tokio::time::advance()` 로
//! 런타임 차원에서 시간 mock 을 제공하므로, sleep/timeout 까지 trait 에
//! 박으면 *중복 추상화* + 도구 작성자 부담. `now()` 만이 *추상이 필요한
//! 지점* — wall-clock 은 tokio 가 mock 못 함 (08-deferred 항목 7).

use std::time::Instant;

/// Wall-clock `now()` 만 노출하는 port.
///
/// driver/adapter 가 구현 (RealClock = `std::time::Instant::now`,
/// MockClock = 테스트용 고정값). kernel 은 *어떤 구현* 이 꽂혔는지 모름 —
/// port/adapter 패턴.
///
/// # Required practices
///
/// - 반환되는 `Instant` 가 동일 클럭 소스임을 보장. `now()` 두 번 호출 시
///   *monotonically non-decreasing*. mock 의 경우 advance 한 만큼만 흐름.
/// - sleep/timeout 메서드를 *추가하지 않는다* — `tokio::time::*` 직접 사용으로
///   충분 (위 모듈 doc 참조).
///
/// # 예시
///
/// ```rust,no_run
/// use std::time::Instant;
/// use fug_kernel::Clock;
///
/// struct RealClock;
/// impl Clock for RealClock {
///     fn now(&self) -> Instant { Instant::now() }
/// }
///
/// let clock: &dyn Clock = &RealClock;
/// let _ = clock.now();
/// ```
pub trait Clock: Send + Sync {
    /// 현재 시각.
    fn now(&self) -> Instant;
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use rstest::{fixture, rstest};

    use super::*;

    struct FixedClock(Instant);

    impl Clock for FixedClock {
        fn now(&self) -> Instant {
            self.0
        }
    }

    #[fixture]
    fn pinned_instant() -> Instant {
        Instant::now()
    }

    #[rstest]
    fn clock_now_returns_configured_instant(pinned_instant: Instant) {
        // arrange
        let clock = FixedClock(pinned_instant);

        // act
        let actual = clock.now();

        // assert
        assert_eq!(pinned_instant, actual);
    }

    #[rstest]
    fn clock_dyn_dispatch_returns_configured_instant(pinned_instant: Instant) {
        // arrange
        let clock = FixedClock(pinned_instant);
        let dyn_clock: &dyn Clock = &clock;

        // act
        let actual = dyn_clock.now();

        // assert
        assert_eq!(pinned_instant, actual);
    }
}
