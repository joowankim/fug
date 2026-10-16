//! `EchoTool` + `MockTool<A, D>` — `pub mod testing` 의 Tool 어댑터.
//!
//! 단위/통합 테스트의 *결정적 도구* 시드. production 코드는 의존하지 않는다.
//!
//! - `EchoTool` 은 *행복 경로* (args 그대로 반환) 회귀에 사용.
//! - `MockTool<A, D>` 는 *generic handler closure + cancel_safety override* 라
//!   *방어 분기* (Execution 에러 / 장기 sleep 으로 Timeout / 다른 cancel safety
//!   분류) 시나리오 재현.

use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use fug_types::{CancelSafety, ToolError, ToolSchema};

use crate::tool::{Tool, ToolExecCtx};

/// 결정적 echo tool — args 를 그대로 `details` 로 반환.
///
/// `Args = Details = serde_json::Value` 라 *어떤 raw JSON* 도 통과. 단위 테스트
/// 의 *행복 경로* 회귀 + doctest 의 *호출 모양* 노출에 사용.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_kernel::{EchoTool, Tool};
///
/// let tool = EchoTool;
/// assert_eq!("echo", tool.name());
/// ```
pub struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    type Args = Value;
    type Details = Value;

    fn name(&self) -> &str {
        "echo"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "echo".into(),
            description: "echoes args back".into(),
            input_schema: "{}".into(),
        }
    }

    async fn execute(
        &self,
        args: Self::Args,
        _ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        Ok(args)
    }
}

/// generic mock tool — handler closure 로 결과 제어 + cancel_safety override.
///
/// 단위 테스트의 *방어 분기* (Execution 에러 / 장기 실행 / Unsafe 분류 등)
/// 재현용. `&self` Tool::execute 요구 (immutable receiver) 를 만족하면서
/// closure 가 typed `A` 를 *값으로* 소비.
///
/// # Required practices
///
/// - handler 가 *반복 호출 가능* 하도록 `Fn(A) -> Fut`. `FnOnce` 는 컴파일 거부.
/// - handler 안에서 *kernel actor 측 채널* 에 send 시도 금지 (deadlock 위험).
///   본 어댑터는 *외부 정책 mocking* 만 책임.
/// - cancel grace 분기 테스트는 handler 안에서 `tokio::time::sleep(grace+ε)` 후
///   결과 반환 — `tokio::test(start_paused = true)` + `advance` 로 시뮬.
///
/// # 예시 (시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use fug_kernel::MockTool;
/// use fug_types::{CancelSafety, ToolError};
/// use serde_json::Value;
///
/// # async fn flow() {
/// let tool: MockTool<Value, Value> =
///     MockTool::new("noop", |a: Value| async move { Ok::<Value, ToolError>(a) })
///         .with_cancel_safety(CancelSafety::Unsafe);
/// # }
/// ```
/// Boxed async handler signature — `clippy::type_complexity` 회피용 alias.
type BoxedAsyncHandler<A, D> =
    Box<dyn Fn(A) -> Pin<Box<dyn Future<Output = Result<D, ToolError>> + Send>> + Send + Sync>;

pub struct MockTool<A, D> {
    name: String,
    cancel_safety: CancelSafety,
    handler: BoxedAsyncHandler<A, D>,
}

impl<A, D> MockTool<A, D>
where
    A: DeserializeOwned + Serialize + Send + Sync + 'static,
    D: Serialize + Send + Sync + 'static,
{
    /// handler closure 기반 mock 생성. 기본 `cancel_safety` = Safe.
    pub fn new<F, Fut>(name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<D, ToolError>> + Send + 'static,
    {
        Self {
            name: name.into(),
            cancel_safety: CancelSafety::Safe,
            handler: Box::new(move |a| Box::pin(handler(a))),
        }
    }

    /// cancel_safety 메타데이터 override — driver wrapper 정책 테스트용.
    pub fn with_cancel_safety(mut self, safety: CancelSafety) -> Self {
        self.cancel_safety = safety;
        self
    }
}

#[async_trait]
impl<A, D> Tool for MockTool<A, D>
where
    A: DeserializeOwned + Serialize + Send + Sync + 'static,
    D: Serialize + Send + Sync + 'static,
{
    type Args = A;
    type Details = D;

    fn name(&self) -> &str {
        &self.name
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name.clone(),
            description: "".into(),
            input_schema: "{}".into(),
        }
    }

    fn cancel_safety(&self) -> CancelSafety {
        self.cancel_safety
    }

    async fn execute(
        &self,
        args: Self::Args,
        _ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        (self.handler)(args).await
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use crate::testing::fresh_exec_pair;

    use super::*;

    #[tokio::test]
    async fn echo_tool_returns_args_as_details() {
        // arrange
        let tool = EchoTool;
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let details = tool
            .execute(json!({"k": "v"}), &ctx)
            .await
            .expect("echo never fails");

        // assert
        assert_eq!(json!({"k": "v"}), details);
    }

    #[tokio::test]
    async fn mock_tool_new_with_handler_invokes_closure() {
        // arrange — handler 가 *수정된* args 반환 (echo 가 아닌 분기 검증).
        let tool: MockTool<u32, u32> =
            MockTool::new("double", |a: u32| async move { Ok::<u32, ToolError>(a * 2) });
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let details = tool.execute(21, &ctx).await.expect("double never fails");

        // assert — handler closure 가 실제로 호출되어 결과 변환.
        assert_eq!(42, details);
    }

    #[rstest]
    fn mock_tool_with_cancel_safety_overrides_default() {
        // arrange
        let tool: MockTool<(), ()> =
            MockTool::new("policy-test", |_a| async move { Ok::<(), ToolError>(()) })
                .with_cancel_safety(CancelSafety::Unsafe);

        // act + assert — builder 가 default Safe 를 Unsafe 로 교체.
        assert_eq!(CancelSafety::Unsafe, tool.cancel_safety());
    }

    #[tokio::test]
    async fn mock_tool_handler_async_error_propagates_to_tool_error() {
        // arrange — handler 가 ToolError::Execution 반환.
        let tool: MockTool<(), ()> = MockTool::new("fail", |_a| async move {
            Err::<(), _>(ToolError::Execution {
                msg: "boom".into(),
            })
        });
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);

        // act
        let result = tool.execute((), &ctx).await;

        // assert
        assert!(matches!(result, Err(ToolError::Execution { msg }) if msg == "boom"));
    }
}
