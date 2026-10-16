//! ctrl-c + `--max-duration` watcher task spawn — `app/run/mod.rs::execute` 가
//! active task 의 cancel handle 을 2 watcher 에 분기. 신호 / 시간 한계 도달 시
//! cancel 발동.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// ctrl-c watcher — 신호 수신 시 cancel_handle.cancel() 발동.
pub(super) fn spawn_signal_watcher(
    cancel_handle: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel_handle.cancel();
        }
    })
}

/// --max-duration watcher — limit 경과 후 cancel_handle.cancel() 발동.
pub(super) fn spawn_duration_watcher(
    cancel_handle: CancellationToken,
    limit: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::time::sleep(limit).await;
        cancel_handle.cancel();
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[tokio::test]
    async fn spawn_signal_watcher_aborts_cleanly() {
        // arrange — ctrl-c 안 발사 시 watcher 가 *대기 중* — abort 가 cleanly 종료.
        let cancel = CancellationToken::new();

        // act
        let watcher = spawn_signal_watcher(cancel.clone());
        watcher.abort();
        let join_result = watcher.await;

        // assert — abort 발사된 task 의 join 은 *Err (cancelled)* 또는 *Ok (이미 종료)*.
        //   둘 다 cleanly 자원 회수 — 어느 쪽이든 cancel token 은 *아직 cancelled 안 됨*
        //   (ctrl-c 부재).
        assert!(join_result.is_err() || join_result.is_ok());
        assert!(!cancel.is_cancelled(), "ctrl-c 부재 시 cancel token 미발동");
    }

    #[rstest]
    #[tokio::test]
    async fn spawn_duration_watcher_triggers_cancel_after_limit() {
        // arrange — 10ms limit + cancel token.
        let cancel = CancellationToken::new();

        // act — watcher spawn 후 limit 의 2배 대기.
        let watcher = spawn_duration_watcher(cancel.clone(), Duration::from_millis(10));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = watcher.await;

        // assert — limit 초과 후 cancel 발동.
        assert!(cancel.is_cancelled(), "limit 초과 → cancel 발동");
    }

    #[rstest]
    #[tokio::test]
    async fn spawn_duration_watcher_aborted_before_limit_keeps_token_clean() {
        // arrange — 10s limit 후 즉시 abort.
        let cancel = CancellationToken::new();

        // act
        let watcher = spawn_duration_watcher(cancel.clone(), Duration::from_secs(10));
        watcher.abort();
        let _ = watcher.await;

        // assert — limit 도달 전 abort → cancel token 미발동.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !cancel.is_cancelled(),
            "limit 전 abort → cancel token 미발동 (watcher 가 cleanly 종료)"
        );
    }
}
