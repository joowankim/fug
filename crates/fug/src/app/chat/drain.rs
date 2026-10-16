//! event stream polling — outcome 도착까지의 drain.
//!
//! `RunLoop` 의 `tokio::select!` 가 쓰는 `EventStream` alias + `Stream::next`
//! 의 `Option` wrapper (`next_event`), 그리고 active turn 의 `outcome_fut` 가
//! resolve 할 때까지 events_stream 을 함께 polling 하며 yields 한 event 를
//! `view.apply` 하는 `drain_events_until` (FUG-87, FUG-91) 을 담는다.

use std::pin::Pin;

use futures::{FutureExt, Stream, StreamExt};

use fug_loop::chat::ChatEvent;
use fug_types::NoCustom;

use crate::app::chat::tui::state::ViewState;

pub(super) type EventStream = Pin<Box<dyn Stream<Item = ChatEvent<NoCustom>> + Send>>;

/// Stream::next 의 `Option` wrapper — `tokio::select!` 의 `, if ...` guard 와
/// 호환.
pub(super) async fn next_event(stream: &mut Option<EventStream>) -> Option<ChatEvent<NoCustom>> {
    match stream {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

/// 외부 `outcome_fut` 가 resolve 할 때까지 *events_stream 도 함께 polling* 후
/// yields 한 event 를 `view.apply` 한다 (FUG-87, FUG-91).
///
/// `ChatEvent::AgentEnd` 가 도착해도 즉시 stream 을 drop 하지 않고 outcome 도착
/// 까지 polling 을 유지한다. routing task 가 events 채널의 `AgentEnd` 를 먼저
/// broadcast 한 뒤 outcomes 채널의 `RunOutcome` 을 받아 `ChatEvent::RunEnded`
/// 를 *후행* broadcast 하므로, 본 invariant 가 부재하면 RunEnded 가 subscriber
/// drop 으로 silent 손실되어 FUG-86 의 Notice 표시가 회귀한다.
///
/// **FUG-91 — biased outcome arm 의 race fix**: routing 의 `broadcast_run_ended`
/// 가 `outcomes_tx.send` 보다 *먼저* 호출 (`routing/mod.rs::drain_on_events_closed`
/// 및 정상 outcomes arm 동일 순서) — 즉 outcome 자리 도달 시점에 `RunEnded`
/// 는 broadcast queue 자리 *이미 enqueued*. 단 `biased` + `outcome 자리 우선
/// return` 자리는 queue 자리 남은 event 를 *drain 부재* — `RunEnded` 가
/// subscriber 측에서 silent 손실. fix 는 outcome 도달 후 `now_or_never` 자리
/// non-blocking drain 으로 broadcast queue 의 남은 event 를 모두 `view.apply`.
///
/// 종결 signal 은 *outcome_fut 의 resolve* 로 단일화. broadcast subscriber 는
/// *producer 측 정합한 종결 signal 도착* 까지 보유 + drain 한다는 일반 invariant
/// — 후속 새 subscriber 추가 시 동일 패턴 적용.
///
/// events_stream 이 자연 종료 (`Stream::next` → `None`) 시 `*events_stream =
/// None` 으로 set 하여 후속 iteration 의 `if events_stream.is_some()` guard 가
/// false 가 되어 outcome arm 만 polled — 무한 spin 차단.
pub(super) async fn drain_events_until<T>(
    events_stream: &mut Option<EventStream>,
    outcome_fut: impl std::future::Future<Output = T>,
    view: &mut ViewState,
) -> T {
    let mut outcome_fut = Box::pin(outcome_fut);
    loop {
        tokio::select! {
            biased;
            res = &mut outcome_fut => {
                // FUG-91 — outcome 자리 받음 후 broadcast queue 자리 남은 event drain.
                // routing 자리 `broadcast_run_ended` → `outcomes_tx.send` 순서 보장이라
                // `RunEnded` 자리 queue 자리 이미 enqueued — non-blocking drain.
                if let Some(stream) = events_stream.as_mut() {
                    while let Some(Some(event)) = stream.next().now_or_never() {
                        view.apply(&event);
                    }
                }
                *events_stream = None;
                return res;
            }
            ev = next_event(events_stream), if events_stream.is_some() => {
                match ev {
                    Some(event) => view.apply(&event),
                    None => { *events_stream = None; }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── FUG-87: drain_events_until — RunEnded 가 AgentEnd 후행 도착 보존 ───

    use crate::app::chat::tui::state::{NoticeKind, RenderedMessage};
    use fug_types::Stop;

    /// FUG-87 — 본 회귀의 직접 명제. routing 이 AgentEnd 를 먼저 broadcast 한
    /// 뒤 *후행* 으로 RunEnded broadcast 했을 때 drain loop 가 RunEnded 를 받아
    /// `view.apply` 까지 도달해 `RenderedMessage::Notice` 가 history 에 push 된다.
    ///
    /// 기존 구현 (`events_stream = None` 즉시) 자리는 RunEnded 가 subscriber drop
    /// 으로 silent 손실 — FUG-86 의 단위 test 가 *broadcast 순서* 자리 invariant
    /// 부재라 catch 안 된 회귀의 통합 layer 회귀.
    #[tokio::test]
    async fn drain_events_until_applies_run_ended_buffered_after_agent_end() {
        // arrange — stream 이 RunEnded(StreamError) 1건 buffered, yield 후 signal_tx
        // send 하여 outcome 그제서야 resolve.
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
        let events: Vec<ChatEvent<NoCustom>> = vec![ChatEvent::RunEnded {
            stop: Stop::StreamError {
                msg: "wire 4xx".into(),
            },
        }];
        let stream = async_stream::stream! {
            for ev in events {
                yield ev;
            }
            let _ = signal_tx.send(());
        };
        let mut events_stream: Option<EventStream> = Some(Box::pin(stream));

        let mut view = ViewState::default();
        view.apply(&ChatEvent::AgentEnd); // simulate prior on_chat_event arm

        let outcome_fut = async move {
            let _ = signal_rx.await;
            "outcome"
        };

        // act
        let result = drain_events_until(&mut events_stream, outcome_fut, &mut view).await;

        // assert — outcome 정상 반환 + Notice (Error) 1건 push.
        assert_eq!("outcome", result);
        let notice_count = view
            .history
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    RenderedMessage::Notice {
                        kind: NoticeKind::Error,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            1, notice_count,
            "RunEnded 가 AgentEnd 후 도착해도 Notice 가 history 에 push 되어야 한다"
        );
        assert!(
            events_stream.is_none(),
            "drain 종료 시 events_stream 은 None set"
        );
    }

    /// FUG-87 — events_stream 이 *먼저* 자연 종료해도 outcome 도착만으로 drain
    /// 이 정상 종결. 무한 대기 부재 명제. drain 의 `None` arm 이 events_stream
    /// 을 None 으로 set 한 후 outcome arm 만 polling.
    #[tokio::test]
    async fn drain_events_until_returns_when_events_stream_closes_before_outcome() {
        // arrange — stream 즉시 종료 (yield 0건), 그 후 signal 발신. async_stream
        // 의 item type 추론을 위해 dead yield 로 type anchor.
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
        let stream = async_stream::stream! {
            if false {
                yield ChatEvent::<NoCustom>::AgentEnd;
            }
            let _ = signal_tx.send(());
        };
        let mut events_stream: Option<EventStream> = Some(Box::pin(stream));

        let mut view = ViewState::default();

        let outcome_fut = async move {
            signal_rx.await.expect("signal received");
            "ok"
        };

        // act
        let result = drain_events_until(&mut events_stream, outcome_fut, &mut view).await;

        // assert — 정상 종결 + history 변경 0 + events_stream None set.
        assert_eq!("ok", result);
        assert_eq!(0, view.history.len());
        assert!(events_stream.is_none());
    }

    /// FUG-91 — `drain_events_until` 자리 *outcome 자리 우선 ready* 자리 race
    /// 회귀. routing 의 `broadcast_run_ended` → `outcomes_tx.send` 자리 순서
    /// 보장으로 outcome 자리 receive 시점 자리 `RunEnded` 자리 broadcast queue
    /// 자리 이미 enqueued — 단 `biased` + outcome 자리 우선 return 자리는 queue
    /// 자리 남은 event 자리 drain 부재 → `RunEnded` 자리 silent drop → FUG-86
    /// 의 Notice 표시 회귀 (사용자 보고: Gemini 503 시 빨강 알림 부재).
    ///
    /// 본 test 자리 *outcome 자리 즉시 ready (preset) + RunEnded 자리 stream
    /// 자리 first event* 자리 직접 시뮬레이션 — biased outcome arm 자리 *먼저*
    /// 진입 후 fix 자리 non-blocking drain 자리 `RunEnded` 자리 view.apply 자리
    /// `Notice` 자리 push 강제.
    #[tokio::test]
    async fn drain_events_until_drains_run_ended_when_outcome_ready_first() {
        // arrange — outcome 자리 이미 resolved (즉시 ready). events_stream 자리
        // RunEnded(StreamError) 자리 첫 event 자리 buffered (pending 자리 부재 —
        // queue 자리 enqueued 자리 race 자리 정확 시뮬레이션).
        let events: Vec<ChatEvent<NoCustom>> = vec![ChatEvent::RunEnded {
            stop: Stop::StreamError {
                msg: "gemini 503".into(),
            },
        }];
        let stream = async_stream::stream! {
            for ev in events {
                yield ev;
            }
        };
        let mut events_stream: Option<EventStream> = Some(Box::pin(stream));

        let mut view = ViewState::default();
        view.apply(&ChatEvent::AgentEnd);

        // outcome 자리 즉시 ready — biased select 자리 outcome arm 자리 *먼저*
        // 진입.
        let outcome_fut = async { "outcome_ready" };

        // act
        let result = drain_events_until(&mut events_stream, outcome_fut, &mut view).await;

        // assert — fix 자리 자리 RunEnded 자리 drain → Notice (Error) push.
        assert_eq!("outcome_ready", result);
        let notice_count = view
            .history
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    RenderedMessage::Notice {
                        kind: NoticeKind::Error,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            1, notice_count,
            "outcome 우선 ready 자리도 RunEnded 자리 broadcast queue 자리 drain 자리 \
             Notice 자리 push 보장 (FUG-86 의 빨강 알림 자리 race 자리 회귀 차단)"
        );
        assert!(
            events_stream.is_none(),
            "drain 종료 자리 events_stream None set"
        );
    }

    /// FUG-87 — RunEnded 부재 자리 (정상 종료 path 또는 구버전 kernel 호환) 자리
    /// drain 이 hang 부재. TurnEnd 같은 정상 mid-run event 가 도착해도 outcome
    /// resolve 시 정상 break + Notice 부재.
    #[tokio::test]
    async fn drain_events_until_does_not_hang_when_only_non_terminal_events_arrive() {
        // arrange — TurnEnd 1건 + stream 종료 + outcome signal.
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
        let events: Vec<ChatEvent<NoCustom>> = vec![ChatEvent::TurnEnd { turn_idx: 0 }];
        let stream = async_stream::stream! {
            for ev in events {
                yield ev;
            }
            let _ = signal_tx.send(());
        };
        let mut events_stream: Option<EventStream> = Some(Box::pin(stream));

        let mut view = ViewState::default();

        // act
        let result = drain_events_until(
            &mut events_stream,
            async move {
                signal_rx.await.expect("signal");
                "ok"
            },
            &mut view,
        )
        .await;

        // assert — TurnEnd 가 적용 (turn 갱신) + Notice 부재. status 합성 형식은
        // state.rs 자리 검증 — 여기선 drain 이 event 를 view 로 흘린 사실만.
        assert_eq!("ok", result);
        assert_eq!(Some(0), view.turn);
        assert!(
            view.history
                .iter()
                .all(|m| !matches!(m, RenderedMessage::Notice { .. })),
            "RunEnded 부재 자리 Notice 부재"
        );
    }

    /// FUG-87 — AgentEnd 후 buffered 가 *복수 event* (TurnEnd + RunEnded) 일 때
    /// 모두 apply. FUG-86 이 새 variant 추가하는 미래 회귀 방어 — drain 이 *특정
    /// variant 만* 처리하는 게 아니라 *모든 buffered events* 를 view 로 흘림.
    #[tokio::test]
    async fn drain_events_until_applies_multiple_buffered_events_post_agent_end() {
        // arrange — AgentEnd 후 buffered: TurnEnd + RunEnded(StreamAborted).
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
        let events: Vec<ChatEvent<NoCustom>> = vec![
            ChatEvent::TurnEnd { turn_idx: 1 },
            ChatEvent::RunEnded {
                stop: Stop::StreamAborted,
            },
        ];
        let stream = async_stream::stream! {
            for ev in events {
                yield ev;
            }
            let _ = signal_tx.send(());
        };
        let mut events_stream: Option<EventStream> = Some(Box::pin(stream));

        let mut view = ViewState::default();
        view.apply(&ChatEvent::AgentEnd);

        let outcome_fut = async move {
            signal_rx.await.expect("signal");
            "done"
        };

        // act
        let result = drain_events_until(&mut events_stream, outcome_fut, &mut view).await;

        // assert — TurnEnd 적용 (turn 갱신) + Notice (Error) 1건 push.
        assert_eq!("done", result);
        assert_eq!(Some(1), view.turn);
        let notice_count = view
            .history
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    RenderedMessage::Notice {
                        kind: NoticeKind::Error,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(1, notice_count);
    }
}
