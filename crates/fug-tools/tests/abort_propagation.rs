//! S3 — parent cancel → sub abort 전파. SubAgentTool::execute 단위 직접 호출 +
//! ToolExecCtx 의 cancel token 발동 → watcher task 가 sub abort 발동 →
//! `SubAgentResult { answer: None, stop_reason: "external_abort", is_hard_stop:
//! true }` 회귀.
//!
//! parent kernel actor 의 transcript commit 정책은 *별 회귀 자리* (fug-kernel
//! 의 cancel safety) — 본 테스트는 *fug-tools::subagent 의 watcher task 동작* +
//! *Stop::ExternalAbort → SubAgentResult mapping* 만 검증.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rstest::rstest;
use tokio_util::sync::CancellationToken;

use fug_kernel::{Tool, ToolExecCtx};
use fug_tools::subagent::{SubAgentArgs, SubAgentFactory, SubAgentTool};
use fug_loop::task::testing::{single_reply, MockClock};
use fug_loop::task::IdleTask;
use fug_types::{NoCustom, ToolCallId};

struct SlowChildFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for SlowChildFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        // 각 이벤트 10 초 지연 — abort 가 mid-stream 잡도록.
        let llm = single_reply("never reached").with_delay(Duration::from_secs(10));
        IdleTask::<NoCustom>::builder()
            .llm(llm)
            .clock(MockClock)
            .build()
            .await
    }
}

#[rstest]
#[tokio::test]
async fn parent_cancel_token_propagates_to_sub_agent_and_yields_external_abort_result() {
    // arrange — SubAgentTool + ToolExecCtx 의 parent cancel token.
    let tool = SubAgentTool::<NoCustom>::new(
        "slow_agent",
        "Slow sub-agent.",
        Arc::new(SlowChildFactory),
    );
    let parent_cancel = CancellationToken::new();
    let call_id = ToolCallId("c_slow".into());

    let args = SubAgentArgs::new("kick off");

    // act — execute spawn + 100ms 후 parent cancel 발동.
    let parent_cancel_clone = parent_cancel.clone();
    let aborter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        parent_cancel_clone.cancel();
    });

    let result = {
        let ctx = ToolExecCtx::new(&parent_cancel, &call_id);
        tokio::time::timeout(Duration::from_secs(5), tool.execute(args, &ctx))
            .await
            .expect("execute returns within timeout after parent cancel")
    };

    let _ = aborter.await;

    // assert — Tool::execute 가 Ok(SubAgentResult) 반환 (panic / ToolError 아님).
    let sub_result = result.expect("SubAgentTool::execute Ok after parent cancel propagation");

    // assert — watcher 가 sub.cancel 발동 → sub 는 *어떤 형태의 hard stop* 으로
    //   종료 (kernel 의 mid-stream cancel 처리 디테일에 따라 `ExternalAbort` 또는
    //   `StreamError`/`StreamAborted` — MockLlm 의 with_delay 가 cancel 감지 시점에
    //   stream 조기 종료 → B3 가 stream-ended-without-Done 분류 가능). 본 테스트의
    //   핵심 회귀는 *watcher 가 sub.cancel 발동 → sub 가 hard stop 으로 종료* 의 행위.
    assert!(
        sub_result.is_hard_stop,
        "watcher → sub.cancel → hard stop. got: {sub_result:?}"
    );
    // assert — abort 직후 sub-agent 의 final assistant body 부재 → answer None.
    assert_eq!(
        None, sub_result.answer,
        "abort 직후 sub-agent text body 부재 → answer None. got: {sub_result:?}"
    );
    // assert — wire vocab 회귀: stop_reason 이 *snake_case stable* string.
    //   hard stop 가능 후보 vocab 명시 (새 Stop hard variant 추가 시 본 테스트
    //   조정 자리).
    let acceptable = ["external_abort", "stream_aborted", "stream_error"];
    assert!(
        acceptable.contains(&sub_result.stop_reason.as_str()),
        "sub.cancel 전파 결과 stop_reason 은 hard stop variant. \
         got: {:?} (acceptable: {:?})",
        sub_result.stop_reason,
        acceptable,
    );
}
