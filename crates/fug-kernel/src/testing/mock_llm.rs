//! Scripted mock `LlmClient` adapter — 단위/통합 테스트 용.
//!
//! `MockLlm::scripted(events)` 가 *사전 정의 시퀀스* 를 순서대로 emit. 선택적
//! `with_delay(Duration)` 으로 chunk 사이 지연 — `#[tokio::test(start_paused =
//! true)]` + `tokio::time::advance` 와 호환 (latency-transparent 시뮬레이션).
//!
//! abort 시뮬: stream 안에서 `cancel.cancelled()` 와 *select* — cancel 발동 시
//! 다음 chunk 직후 즉시 종료 (실 provider 의 cancel grace 와 정합).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_stream::stream;
use async_trait::async_trait;
use futures::stream::BoxStream;
use tokio_util::sync::CancellationToken;

use fug_types::LlmRequest;

use crate::llm::{LlmClient, LlmError, LlmStreamEvent};

/// 스크립트형 mock LlmClient.
///
/// `&self` LlmClient impl 요구를 만족하기 위해 `events: Mutex<Vec<_>>` 보관 —
/// `stream()` 호출 시 lock 후 `drain()` (단일 thread per stream 이라 경합 0).
///
/// **One-shot**: 한 인스턴스의 `stream()` 호출 *한 번* 만 스크립트 emit. 두 번째
/// 호출은 *빈 stream* (drain 이 events vec 을 비웠기 때문). 같은 시나리오를 두
/// 번 검증하려면 *별 인스턴스* 두 개 생성. 테스트 fixture 에서 invariant.
///
/// # 예시 (시그니처 + 호출 모양)
///
/// ```rust,no_run
/// use fug_kernel::{LlmClient, LlmStreamEvent, MockLlm};
/// use fug_types::{LlmRequest, LlmStopReason, MessageId};
/// use tokio_util::sync::CancellationToken;
///
/// # async fn flow() {
/// let llm = MockLlm::scripted(vec![
///     Ok(LlmStreamEvent::MessageStart { id: MessageId("m_1".into()) }),
///     Ok(LlmStreamEvent::Done { stop_reason: LlmStopReason::EndTurn, usage: None }),
/// ]);
/// let cancel = CancellationToken::new();
/// let _stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
/// # }
/// ```
pub struct MockLlm {
    events: Mutex<Vec<Result<LlmStreamEvent, LlmError>>>,
    delay: Option<Duration>,
}

impl MockLlm {
    /// 사전 정의 시퀀스로 mock 생성.
    pub fn scripted(events: Vec<Result<LlmStreamEvent, LlmError>>) -> Self {
        Self {
            events: Mutex::new(events),
            delay: None,
        }
    }

    /// chunk 사이 지연 옵션 — `tokio::time::pause()` 와 호환.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

#[async_trait]
impl LlmClient for MockLlm {
    async fn stream<'a>(
        &'a self,
        _req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let events: Vec<_> = self
            .events
            .lock()
            .expect("MockLlm events mutex poisoned")
            .drain(..)
            .collect();
        let delay = self.delay;
        Box::pin(stream! {
            for event in events {
                if let Some(d) = delay {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(d) => {}
                    }
                }
                if cancel.is_cancelled() {
                    return;
                }
                yield event;
            }
        })
    }
}

/// `MockLlm` 의 *multi-turn 확장* — `stream()` 호출 마다 *다음 script* 를 emit.
///
/// `MockLlm` 가 *one-shot* (한 인스턴스 = 한 turn) 인 반면 본 mock 은 *turn 마다
/// 다른 script* 가 필요한 시나리오용 (A2 run_turn_loop multi-turn 회귀,
/// KernelActor 의 consecutive Start 회귀 등).
///
/// # 예시
///
/// ```rust,no_run
/// use fug_kernel::testing::{MultiTurnMockLlm, llm_scripts::{tool_call_script, no_tool_call_script}};
///
/// let llm = MultiTurnMockLlm::new(vec![
///     tool_call_script(),     // turn 1: toolCall
///     tool_call_script(),     // turn 2: toolCall
///     no_tool_call_script(),  // turn 3: NoToolCalls Stop
/// ]);
/// ```
///
/// **One-shot 회귀**: 사전 정의 script 가 모두 소진된 후 `stream()` 호출 시
/// *빈 stream* 반환 — B3 의 *stream ended without Done* StreamError 유발 (정합).
pub struct MultiTurnMockLlm {
    scripts: Mutex<VecDeque<Vec<Result<LlmStreamEvent, LlmError>>>>,
    delay: Option<Duration>,
}

impl MultiTurnMockLlm {
    /// 사전 정의 turn 별 script 묶음으로 mock 생성.
    pub fn new(scripts: Vec<Vec<Result<LlmStreamEvent, LlmError>>>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into()),
            delay: None,
        }
    }

    /// chunk 사이 지연 옵션 — `MockLlm::with_delay` 와 동일 semantics. mid-run
    /// abort/shutdown/inject race 시뮬에 사용.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

#[async_trait]
impl LlmClient for MultiTurnMockLlm {
    async fn stream<'a>(
        &'a self,
        _req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let events = self
            .scripts
            .lock()
            .expect("MultiTurnMockLlm scripts mutex poisoned")
            .pop_front()
            .unwrap_or_default();
        let delay = self.delay;
        Box::pin(stream! {
            for event in events {
                if let Some(d) = delay {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(d) => {}
                    }
                }
                if cancel.is_cancelled() {
                    return;
                }
                yield event;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::stream::StreamExt;
    use tokio_util::sync::CancellationToken;

    use fug_types::{LlmRequest, LlmStopReason, MessageId};

    use crate::llm::{LlmClient, LlmStreamEvent};

    use super::*;

    #[tokio::test]
    async fn mock_llm_emits_scripted_sequence_in_order() {
        // arrange — provider 모양: MessageStart → Chunk → Done.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_1".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "hi".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let cancel = CancellationToken::new();

        // act
        let mut stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
        let mut collected = Vec::new();
        while let Some(ev) = stream.next().await {
            collected.push(ev.expect("scripted events have no errors"));
        }

        // assert — 스크립트 *순서 그대로* emit.
        assert_eq!(3, collected.len());
        assert!(matches!(
            collected[0],
            LlmStreamEvent::MessageStart { ref id } if id.0 == "m_1"
        ));
        assert!(matches!(collected[1], LlmStreamEvent::Chunk { ref delta } if delta == "hi"));
        assert!(matches!(collected[2], LlmStreamEvent::Done { .. }));
    }

    #[tokio::test]
    async fn mock_llm_terminates_on_cancel_between_events() {
        // arrange — 3 event scripted. cancel 발동을 첫 event 직후로 시뮬.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_2".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "first".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let cancel = CancellationToken::new();

        // act — 첫 event 받은 직후 cancel → 다음 next() 호출 시 cancel 체크가
        // *yield 전* 에 발동해 stream 종료. delay 없이도 polling 패턴 검증.
        let mut stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
        let first = stream.next().await.expect("first event must arrive");
        cancel.cancel();
        let next = stream.next().await;

        // assert — 첫 이벤트는 도착, cancel 후 None 으로 stream 종료 (후속 2 event 버려짐).
        assert!(matches!(first, Ok(LlmStreamEvent::MessageStart { .. })));
        assert!(next.is_none());
    }

    #[tokio::test]
    async fn mock_llm_respects_delay_via_real_sleep() {
        // arrange — 짧은 delay 가 *실제* tokio::sleep 으로 통과되는지 회귀 (flaky 위험 ↓).
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_3".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ])
        .with_delay(Duration::from_millis(5));
        let cancel = CancellationToken::new();
        let start = std::time::Instant::now();

        // act
        let mut stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
        let mut count = 0;
        while stream.next().await.is_some() {
            count += 1;
        }

        // assert — 2 event 모두 도착 + 최소 delay×2 만큼 시간 경과 (≥ 5ms).
        assert_eq!(2, count);
        assert!(start.elapsed() >= Duration::from_millis(5));
    }

    #[tokio::test(start_paused = true)]
    async fn mock_llm_yields_event_before_cancel_then_terminates() {
        // *delay 있는 path 의 양 arm* 커버 — 첫 event 가 delay sleep 통과 후
        // yield 되고, 두 번째 event 는 cancel branch 가 select! 즉시 fire 로 종료.
        // 자매 테스트 `terminates_during_sleep_when_cancelled` (cancel 이 첫 sleep
        // 도중 발동, 데이터 흐름 0) 와 *직교 시나리오*.

        // arrange — 3 events, delay 10ms. start_paused + auto-advance 로 결정적 타이밍.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_partial".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "x".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ])
        .with_delay(Duration::from_millis(10));
        let cancel = CancellationToken::new();

        // act — 첫 event (auto-advance 가 sleep 10ms 통과) 받은 직후 cancel 발동.
        // 두 번째 next() 는 cancel branch 가 select! 즉시 fire → None.
        let mut stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
        let first = stream.next().await;
        cancel.cancel();
        let second = stream.next().await;

        // assert
        assert!(matches!(
            first,
            Some(Ok(LlmStreamEvent::MessageStart { .. }))
        ));
        assert!(second.is_none());
    }

    #[tokio::test]
    async fn mock_llm_terminates_during_sleep_when_cancelled() {
        // real-time 50ms cancel vs 10s sleep 비율로 *cancel branch 우위* 를 검증.
        // start_paused 비호환 — spawn 안 sleep 도 멈춰 deadlock. real-time 의존 의도.

        // arrange — delay 가 충분히 길어 sleep 중 cancel 가 *select! 의 cancel branch*
        // 를 trigger. 정상 timeline 보다 *훨씬 빨리* stream 종료.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_long".into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ])
        .with_delay(Duration::from_secs(10));
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();

        // act — 50ms 후 cancel 발동. select! 가 sleep 대신 cancel.cancelled() 선택.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_clone.cancel();
        });
        let start = std::time::Instant::now();
        let mut stream = llm.stream(LlmRequest::new("mock-model"), &cancel).await;
        let first_after_cancel = stream.next().await;

        // assert — sleep 10s 보다 *훨씬 빨리* 종료 (cancel branch 확정).
        assert!(first_after_cancel.is_none());
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
