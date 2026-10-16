//! `ActiveChat::events()` 의 *fresh subscribe* 분기 회귀 (active.rs:106).
//!
//! 첫 호출: primary_receiver take. 후속 호출: 호출 시점 position 부터 fresh
//! subscribe. *다중 view 동시 구독* 시나리오 지원. η-1 시점 통합 테스트는
//! 첫 호출만 → 후속 호출 분기 미exercised. 본 테스트가 그 자리 회귀 가드.
//!
//! task 측 `task_active_events_multi_subscribe.rs` 와 *대칭 정합* (FUG-57).

use futures::StreamExt;

use fug_loop::chat::testing::{single_reply, MockClock};
use fug_loop::chat::IdleChat;
use fug_types::NoCustom;

#[tokio::test]
async fn active_events_second_call_yields_fresh_subscriber() {
    // arrange — single_reply (자연 종료, task 측 대칭).
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(single_reply("done"))
        .clock(MockClock)
        .build()
        .await;
    let active = idle.start_with_text("hello").await;

    // act — events() 두 번 호출. 첫: primary_receiver take. 둘: fresh subscribe.
    let stream1 = active.events();
    let stream2 = active.events();

    // 두 stream 모두 *완전히 소비 가능* — fresh subscriber 가 active broadcast 에
    // 합류 자체 가능 (호출 시점 이후 발화는 둘 다 받음). 첫 stream 은 primary
    // receiver 라 *시작부터 lossless*, 둘은 *호출 시점부터*.
    let drain1 = tokio::spawn(async move {
        futures::pin_mut!(stream1);
        let mut count = 0;
        while stream1.next().await.is_some() {
            count += 1;
        }
        count
    });
    let drain2 = tokio::spawn(async move {
        futures::pin_mut!(stream2);
        let mut count = 0;
        while stream2.next().await.is_some() {
            count += 1;
        }
        count
    });

    // outcome 대기 → 두 stream 자연 종료 (AgentEnd 후 break).
    let (_outcome, _idle) = active.outcome().await;
    let count1 = drain1.await.expect("drain1 join");
    let count2 = drain2.await.expect("drain2 join");

    // assert — 두 stream 모두 *최소 1 이벤트 이상* 받음 (AgentEnd 도달).
    assert!(
        count1 >= 1,
        "primary stream received events. got count {count1}"
    );
    assert!(
        count2 >= 1,
        "fresh subscriber received events. got count {count2}"
    );
    // assert — primary 자리 *시작부터 lossless* / fresh 자리 *호출 시점부터* —
    // count1 >= count2 자리 *broadcast channel 자리 수학 invariant* 자연.
    assert!(
        count1 >= count2,
        "primary stream (시작부터 lossless) ≥ fresh subscriber (호출 시점부터). \
         got count1={count1}, count2={count2}"
    );
}
