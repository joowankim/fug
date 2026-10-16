//! `KernelCommand` — driver → kernel mailbox 의 명령 enum + 부속 타입.
//!
//! mpsc bounded(64) channel 에 들어감. `#[non_exhaustive]` *부착 안 함* — 본
//! enum 은 *내부 프로토콜* 이라 variant 추가 시 driver match 가 *반드시* 깨져야
//! 안전 (새 명령을 driver 가 모르게 무시 = 버그 잠재). exhaustive match 강제가
//! 더 안전.
//!
//! `KernelCommand` 자체에 `Clone` 미부여 — `Shutdown.ack` 의
//! `oneshot::Sender<()>` 가 Clone 불가. commands mpsc 는 *단일 consumer* 라
//! Clone 필요 없음.

use std::time::Duration;

use fug_types::{AgentMessage, Committed, CustomMsg};
use tokio::sync::oneshot;

use crate::config::ToolExecutionMode;

/// driver 가 kernel actor 에 보내는 명령.
///
/// # variant 의미 (03-channels.md A 항)
///
/// - `Start { prompts }`: 새 run 시작 (A1 setup).
/// - `Resume`: 직전 transcript 이어받기 (A1, `Stop::InvalidResume` 검증).
/// - `Steer { message }`: 진행 중 turn 으로 메시지 injection (B9 pull).
/// - `FollowUp { message }`: Soft stop 후 follow-up queue 에 enqueue (A3).
/// - `UpdateConfig(patch)`: `KernelConfig` 의 부분 갱신.
/// - `Shutdown { kind, ack }`: 종료 명령. `ack` oneshot 으로 완료 신호.
///
/// # Required practices
///
/// - 새 variant 추가 시 *kernel actor 의 match + driver 측 match* 둘 다
///   동시 갱신. exhaustive match 가 잡아준다.
///
/// # 예시
///
/// ```rust,no_run
/// use tokio::sync::oneshot;
/// use fug_kernel::{KernelCommand, ShutdownKind};
/// use fug_types::NoCustom;
///
/// let (tx, _rx) = oneshot::channel::<()>();
/// let cmd: KernelCommand<NoCustom> = KernelCommand::Shutdown {
///     kind: ShutdownKind::Graceful,
///     ack: tx,
/// };
/// match cmd {
///     KernelCommand::Shutdown { .. } => (),
///     _ => unreachable!(),
/// }
/// ```
#[derive(Debug)]
pub enum KernelCommand<C: CustomMsg> {
    /// 새 run 시작 — prompts 가 A1 setup 의 초기 pending 으로 들어감.
    Start {
        prompts: Vec<Committed<AgentMessage<C>>>,
    },
    /// 직전 transcript 이어받기.
    Resume,
    /// 진행 중 turn 으로 메시지 injection (turn boundary 에서 pending push).
    Steer {
        message: Committed<AgentMessage<C>>,
    },
    /// Soft stop 후 follow-up queue 에 enqueue.
    FollowUp {
        message: Committed<AgentMessage<C>>,
    },
    /// `KernelConfig` 의 부분 갱신.
    UpdateConfig(ConfigPatch),
    /// 종료 명령 — `ack` oneshot 으로 완료 신호.
    Shutdown {
        kind: ShutdownKind,
        ack: oneshot::Sender<()>,
    },
}

/// Shutdown 명령의 종류.
///
/// - `Graceful`: 진행 중 turn 마무리 + commits drain + outcome 전송 후 종료.
/// - `Immediate`: abort 후 즉시 종료. 진행 중 도구는 `cancel_grace_period`
///   안에서만 cleanup.
///
/// 2 variant 외 도입은 *큰 디자인 변경* 이므로 `#[non_exhaustive]` 부착 안 함 —
/// 새 종류 추가 시 호출측이 변경됨을 컴파일러가 잡아준다.
///
/// # 예시
///
/// ```
/// use fug_kernel::ShutdownKind;
///
/// assert_ne!(ShutdownKind::Graceful, ShutdownKind::Immediate);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownKind {
    /// 진행 중 turn 마무리 + commits drain + outcome 전송 후 종료.
    Graceful,
    /// abort 후 즉시 종료. cancel_grace_period 안에서만 도구 cleanup.
    Immediate,
}

/// `KernelConfig` 의 부분 갱신용 patch.
///
/// 각 필드 `Some(v)` = 명시 값으로 override, `None` = 변경 없음.
///
/// `#[non_exhaustive]` — 후속 필드 추가가 외부 crate 비파괴.
/// `Default::default()` 는 모든 필드 `None` (= 변경 없음).
///
/// # 예시
///
/// ```
/// use std::time::Duration;
/// use fug_kernel::ConfigPatch;
///
/// let mut patch = ConfigPatch::default();
/// patch.llm_deadline = Some(Duration::from_secs(120));
/// assert_eq!(Some(Duration::from_secs(120)), patch.llm_deadline);
/// assert!(patch.hook_deadline.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfigPatch {
    /// `KernelConfig::llm_deadline` 갱신값.
    pub llm_deadline: Option<Duration>,
    /// `KernelConfig::hook_deadline` 갱신값.
    pub hook_deadline: Option<Duration>,
    /// `KernelConfig::cancel_grace_period` 갱신값.
    pub cancel_grace_period: Option<Duration>,
    /// `KernelConfig::tool_deadline` 갱신값.
    pub tool_deadline: Option<Duration>,
    /// `KernelConfig::default_tool_execution` 갱신값 (ζ-5b).
    pub tool_execution: Option<ToolExecutionMode>,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use tokio::sync::oneshot;

    use fug_types::NoCustom;

    use super::*;

    #[rstest]
    fn shutdown_kind_variants_are_distinct() {
        // act + assert
        assert_ne!(ShutdownKind::Graceful, ShutdownKind::Immediate);
    }

    #[rstest]
    fn shutdown_kind_copy_preserves_value() {
        // arrange
        let original = ShutdownKind::Graceful;

        // act — Copy 라 직접 복사
        let copied = original;

        // assert
        assert_eq!(original, copied);
    }

    #[rstest]
    fn config_patch_default_has_all_none() {
        // act
        let patch = ConfigPatch::default();

        // assert
        assert!(patch.llm_deadline.is_none());
        assert!(patch.hook_deadline.is_none());
        assert!(patch.cancel_grace_period.is_none());
        assert!(patch.tool_deadline.is_none());
        assert!(patch.tool_execution.is_none());
    }

    #[rstest]
    fn config_patch_tool_execution_round_trip() {
        // ζ-5b: Default None / Some(Parallel) override 회귀.
        // arrange
        let default_patch = ConfigPatch::default();

        // act
        let overridden = ConfigPatch {
            tool_execution: Some(ToolExecutionMode::Parallel),
            ..Default::default()
        };

        // assert
        assert!(default_patch.tool_execution.is_none());
        assert_eq!(Some(ToolExecutionMode::Parallel), overridden.tool_execution);
        assert!(overridden.llm_deadline.is_none());
    }

    #[rstest]
    fn config_patch_partial_override_keeps_others_none() {
        // arrange + act — 자기 crate 라 struct literal 허용 (외부 doctest 는 mutate 패턴).
        let patch = ConfigPatch {
            llm_deadline: Some(Duration::from_secs(120)),
            ..Default::default()
        };

        // assert
        assert_eq!(Some(Duration::from_secs(120)), patch.llm_deadline);
        assert!(patch.hook_deadline.is_none());
        assert!(patch.cancel_grace_period.is_none());
    }

    #[rstest]
    fn config_patch_clone_preserves_fields() {
        // arrange
        let patch = ConfigPatch {
            hook_deadline: Some(Duration::from_secs(3)),
            ..Default::default()
        };

        // act
        let cloned = patch.clone();

        // assert
        assert_eq!(patch, cloned);
    }

    #[rstest]
    fn kernel_command_resume_pattern_matches() {
        // arrange
        let cmd: KernelCommand<NoCustom> = KernelCommand::Resume;

        // act + assert
        assert!(matches!(cmd, KernelCommand::Resume));
    }

    #[rstest]
    fn kernel_command_shutdown_holds_kind_and_ack() {
        // arrange
        let (tx, _rx) = oneshot::channel::<()>();
        let cmd: KernelCommand<NoCustom> = KernelCommand::Shutdown {
            kind: ShutdownKind::Immediate,
            ack: tx,
        };

        // act + assert
        match cmd {
            KernelCommand::Shutdown { kind, ack: _ } => {
                assert_eq!(ShutdownKind::Immediate, kind);
            }
            _ => panic!("expected Shutdown"),
        }
    }

    #[rstest]
    fn kernel_command_update_config_carries_patch() {
        // arrange
        let patch = ConfigPatch {
            llm_deadline: Some(Duration::from_secs(45)),
            ..Default::default()
        };
        let cmd: KernelCommand<NoCustom> = KernelCommand::UpdateConfig(patch);

        // act + assert
        match cmd {
            KernelCommand::UpdateConfig(d) => {
                assert_eq!(Some(Duration::from_secs(45)), d.llm_deadline);
            }
            _ => panic!("expected UpdateConfig"),
        }
    }
}
