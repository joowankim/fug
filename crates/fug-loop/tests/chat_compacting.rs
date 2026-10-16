//! η-2c: `CompactingBehavior` 가 *kernel B2 transform_context 시점에 transcript
//! 가지치기* — multi-turn LLM 호출 시 인자 메시지 수가 keep_last 이하로 제한되는지
//! e2e 회귀.
//!
//! 검증 방법: 자체 capture LLM 이 *각 turn 의 LlmRequest.messages 길이* 를
//! `Arc<Mutex<Vec<usize>>>` 에 기록 → multi-turn 진행 후 max 길이 ≤ keep_last
//! (+ optional system prompt 1) 확인.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream::{self, BoxStream};
use tokio_util::sync::CancellationToken;

use fug_loop::chat::testing::{drain_events_until_outcome, MockClock};
use fug_loop::chat::{CompactingBehavior, IdleChat};
use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::{AgentMessage, LlmRequest, LlmStopReason, MessageId, NoCustom, Partial};

/// turn 마다 *LlmRequest.messages 길이* 를 capture + scripted reply.
struct CaptureLlm {
    captured_lens: Arc<Mutex<Vec<usize>>>,
    replies: Mutex<std::collections::VecDeque<String>>,
}

impl CaptureLlm {
    fn new(replies: Vec<String>) -> (Self, Arc<Mutex<Vec<usize>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                captured_lens: captured.clone(),
                replies: Mutex::new(replies.into()),
            },
            captured,
        )
    }
}

#[async_trait]
impl LlmClient for CaptureLlm {
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        // capture — LlmRequest.messages 의 *길이* 만 기록 (실 메시지는 무관).
        self.captured_lens
            .lock()
            .expect("poisoned")
            .push(req.messages.len());

        let text = self
            .replies
            .lock()
            .expect("poisoned")
            .pop_front()
            .unwrap_or_else(|| "default".to_string());
        let idx = self.captured_lens.lock().expect("poisoned").len();

        let events = vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId(format!("m_{idx}")),
            }),
            Ok(LlmStreamEvent::Chunk { delta: text }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ];
        Box::pin(stream::iter(events))
    }
}

#[tokio::test]
async fn compacting_behavior_limits_llm_input_to_keep_last() {
    // arrange — CompactingBehavior(keep_last: 2) — 매 turn LLM 이 *최대 2 메시지*
    // 만 봐야 함.
    let (capture_llm, captured_lens) =
        CaptureLlm::new(vec!["r1".into(), "r2".into(), "r3".into(), "r4".into()]);
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(capture_llm)
        .clock(MockClock)
        .behavior(CompactingBehavior { keep_last: 2 })
        .build()
        .await;

    // act — 1차 turn (user "hi" → r1 → no tool → soft stop).
    // 단일 turn 으로는 transcript 가 적어서 *키프-라스트* 효과 보기 어려움.
    // multi-turn 시나리오: 첫 turn 후 idle 로 돌아오면 transcript 가 누적된 상태.
    // 본 시나리오에서는 *1회 start_with_text 후 5 메시지 transcript* (User +
    // 5 prompts 식) — 다만 chat-loop 의 IdleChat 가 multi-turn 진행은 *kernel
    // 의 turn loop* 안. 따라서 user "hi" 후 어시스턴트는 *1회만 호출* 됨.
    //
    // 대안 시나리오: prompts 로 *초기 transcript 5 메시지 시드* + start →
    // CompactingBehavior 가 LLM 호출 직전 transcript[3..] 만 전달.
    let prompts = vec![
        Partial(AgentMessage::<NoCustom>::User("msg_0".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("msg_1".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("msg_2".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("msg_3".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("msg_4".into())).commit(),
    ];

    let active = idle.start(prompts).await;
    let idle = drain_events_until_outcome(active).await;
    idle.shutdown().await;

    // assert — capture_llm 가 본 첫 turn 의 messages 길이 = keep_last(=2).
    // (transcript 5 메시지 → CompactingBehavior 가 마지막 2 만 전달.)
    let lens = captured_lens.lock().expect("poisoned").clone();
    assert!(!lens.is_empty(), "최소 1회 LLM 호출");
    assert_eq!(
        2, lens[0],
        "첫 turn LLM 인자 messages 길이 = keep_last(2), got: {}",
        lens[0]
    );
}

#[tokio::test]
async fn no_compacting_passes_full_transcript_baseline() {
    // arrange — η-1 baseline (DefaultChatBehavior) — 회귀 확인 차원에서 *전체
    // transcript* 가 전달되는지.
    let (capture_llm, captured_lens) = CaptureLlm::new(vec!["r1".into()]);
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(capture_llm)
        .clock(MockClock)
        // behavior 명시 안 함 → DefaultChatBehavior passthrough.
        .build()
        .await;

    let prompts = vec![
        Partial(AgentMessage::<NoCustom>::User("m0".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("m1".into())).commit(),
        Partial(AgentMessage::<NoCustom>::User("m2".into())).commit(),
    ];

    let active = idle.start(prompts).await;
    let idle = drain_events_until_outcome(active).await;
    idle.shutdown().await;

    // assert — default behavior 하에 전체 transcript (3 메시지) 가 LLM 인자.
    let lens = captured_lens.lock().expect("poisoned").clone();
    assert_eq!(
        vec![3],
        lens,
        "DefaultChatBehavior passthrough — 전체 3 메시지 전달",
    );
}
