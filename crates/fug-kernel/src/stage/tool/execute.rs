//! C4 Tool-Stage — `Tool::execute` 호출 + deadline + cancel grace.
//!
//! design ref: `docs/concept/04-stages.md § C4 execute`,
//! `docs/concept/06-defensive-design.md § "Floor 1 latency 계약"`.
//!
//! `PermittedCall<Value>::execute` transition 메서드 — self 소비.
//! cancel branch 가 *cancel grace* 안에 cleanup 기회 부여 — grace 안 완료면
//! 결과 통과, 초과면 future drop + `ToolError::Cancelled`.

use std::time::Duration;

use fug_types::ToolError;
use serde_json::Value;

use crate::tool::{ErasedTool, ToolExecCtx};
use crate::typestate::call::PermittedCall;

impl PermittedCall<Value> {
    /// C4 Tool-Stage — `Tool::execute` 호출. self 소비 (다중 실행 차단, I9).
    ///
    /// 종료 분기:
    /// - tool 이 `tool_deadline` 안 정상/도메인-에러 종료 → 그 결과 그대로.
    /// - `tool_deadline` 초과 → `ToolError::Timeout` (future drop = leak).
    /// - cancel 신호 후 `cancel_grace` 안 종료 → tool 결과 통과 (cleanup 성공).
    /// - cancel 신호 후 `cancel_grace` 초과 → `ToolError::Cancelled` + future leak
    ///   (defensive-design "tool cancel 무시 → grace period 후 leak + 진행").
    ///
    /// # Required practices
    ///
    /// - self 소비 — 동일 `PermittedCall` 의 두 번째 execute 호출이 *컴파일 거부* (I9).
    /// - `biased;` 로 cancel branch 우선 — 동시 발생 시 cancel 이 timeout 보다 *의미적 우선*.
    pub async fn execute(
        self,
        tool: &dyn ErasedTool,
        ctx: &ToolExecCtx<'_>,
        tool_deadline: Duration,
        cancel_grace: Duration,
    ) -> Result<Value, ToolError> {
        let exec = tool.execute_erased_value(self.args, ctx);
        futures::pin_mut!(exec);

        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                // cancel 후에도 tool 에게 cleanup 기회. grace 내 완료면 그 결과,
                // 초과면 future drop + Cancelled (defensive-design § "latency 계약").
                match tokio::time::timeout(cancel_grace, &mut exec).await {
                    Ok(inner) => inner,
                    Err(_)    => Err(ToolError::Cancelled),
                }
            }
            outcome = tokio::time::timeout(tool_deadline, &mut exec) => match outcome {
                Ok(inner) => inner,
                Err(_)    => Err(ToolError::Timeout),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{json, Value};

    use fug_types::ToolError;

    use crate::testing::{fresh_exec_pair, EchoTool, MockTool};
    use crate::tool::{ErasedTool, ToolAdapter};

    use super::*;

    fn permitted_value() -> PermittedCall<Value> {
        PermittedCall {
            args: json!({"k": "v"}),
        }
    }

    #[tokio::test]
    async fn permitted_call_execute_returns_value_on_success() {
        // arrange
        let adapter = ToolAdapter(EchoTool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_secs(5), Duration::from_secs(5))
            .await
            .expect("success path");

        // assert — EchoTool 이 args 그대로.
        assert_eq!(json!({"k": "v"}), result);
    }

    #[tokio::test]
    async fn permitted_call_execute_returns_execution_error_when_tool_fails() {
        // arrange — MockTool 이 Err(Execution) 반환.
        let tool: MockTool<Value, Value> = MockTool::new("failing", |_a| async move {
            Err::<Value, _>(ToolError::Execution {
                msg: "boom".into(),
            })
        });
        let adapter = ToolAdapter(tool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_secs(5), Duration::from_secs(5))
            .await;

        // assert
        assert!(matches!(result, Err(ToolError::Execution { msg }) if msg == "boom"));
    }

    #[tokio::test(start_paused = true)]
    async fn permitted_call_execute_returns_timeout_when_deadline_exceeded() {
        // arrange — 1 year sleep, 50ms deadline. start_paused + auto-advance.
        let tool: MockTool<Value, Value> = MockTool::new("slow", |a: Value| async move {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            Ok::<Value, ToolError>(a)
        });
        let adapter = ToolAdapter(tool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_millis(50), Duration::from_secs(1))
            .await;

        // assert
        assert!(matches!(result, Err(ToolError::Timeout)));
    }

    #[tokio::test]
    async fn permitted_call_execute_passes_tool_result_when_cleanup_completes_within_grace() {
        // arrange — cancel pre-set + EchoTool (instant). cancel branch 안 exec 가
        // grace 안 완료 → tool 결과 통과 (cancel 됐어도 cleanup 성공으로 해석).
        let adapter = ToolAdapter(EchoTool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        cancel.cancel();
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_secs(5), Duration::from_secs(1))
            .await
            .expect("cleanup within grace → result preserved");

        // assert — args 가 echo 로 돌아옴.
        assert_eq!(json!({"k": "v"}), result);
    }

    #[tokio::test(start_paused = true)]
    async fn permitted_call_execute_returns_cancelled_when_cleanup_exceeds_grace() {
        // arrange — cancel pre-set + slow tool (sleep > grace).
        let tool: MockTool<Value, Value> = MockTool::new("slow", |a: Value| async move {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            Ok::<Value, ToolError>(a)
        });
        let adapter = ToolAdapter(tool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        cancel.cancel();
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_secs(60), Duration::from_millis(50))
            .await;

        // assert
        assert!(matches!(result, Err(ToolError::Cancelled)));
    }

    #[tokio::test]
    async fn permitted_call_execute_propagates_domain_error_through_cancel_branch() {
        // arrange — cancel pre-set + tool 이 *grace 안* domain error 반환. cancel
        // branch 의 timeout(grace, exec) 이 Ok(Err(Execution)) 받아 propagate.
        let tool: MockTool<Value, Value> = MockTool::new("fail-fast", |_a| async move {
            Err::<Value, _>(ToolError::Execution {
                msg: "cleanup failed".into(),
            })
        });
        let adapter = ToolAdapter(tool);
        let erased: &dyn ErasedTool = &adapter;
        let (cancel, id) = fresh_exec_pair("c1");
        cancel.cancel();
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = permitted_value()
            .execute(erased, &ctx, Duration::from_secs(5), Duration::from_secs(1))
            .await;

        // assert — Cancelled 가 아닌 도메인 에러 (cleanup 결과를 잃지 않음).
        assert!(matches!(
            result,
            Err(ToolError::Execution { msg }) if msg == "cleanup failed"
        ));
    }
}
