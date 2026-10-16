//! Tool port + type-erased adapter + registry base.
//!
//! - `Tool`: driver/사용자가 구현하는 *typed* port. `Args` / `Details`
//!   associated type 으로 strong typing. *object-safe 가 아님* (`Args`/`Details`
//!   때문).
//! - `ErasedTool`: kernel-internal *object-safe* trait. registry 에 `Box<dyn
//!   ErasedTool>` 로 보관, stage 가 호출.
//! - `ToolAdapter<T: Tool>`: `Tool` 을 `ErasedTool` 로 bridge — typed `Args` /
//!   `Details` 와 `serde_json::Value` 사이 (de)serialize 를 흡수.
//! - `ToolRegistry`: 정책 검증 없는 *base* (08-deferred 항목 5). driver wrapper
//!   (`ChatToolRegistry` / `TaskToolRegistry`) 가 η/θ-1 에서 cancel safety
//!   정책을 얹어 감싼다.

use std::collections::HashMap;

use async_trait::async_trait;
use fug_types::{CancelSafety, ToolCallId, ToolError, ToolSchema};
use tokio_util::sync::CancellationToken;

/// driver/사용자가 구현하는 *typed* tool port.
///
/// `Args` 는 LLM 이 emit 한 raw JSON 을 deserialize 받을 타입,
/// `Details` 는 LLM 으로 직렬화될 결과 타입.
///
/// # Required practices
///
/// - `cancel_safety()` default 는 `CancelSafety::Safe` — 부수효과 없는 도구.
///   파일/네트워크 mutate 등 부수효과 있으면 *반드시* `Unsafe` 또는
///   `RequiresCleanup` 로 override.
/// - `execute` 안에서 `ctx.cancel.is_cancelled()` 를 *주기적으로 확인* —
///   장기 실행 도구는 abort 신호를 honor 해야 grace period 안에 종료 가능.
/// - panic 대신 `ToolError::Execution { msg }` 반환 — ground-truth § 6
///   errors-as-data.
///
/// # 예시 (ζ-5a 이후 사용 모양 — 시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use async_trait::async_trait;
/// use fug_kernel::{Tool, ToolExecCtx};
/// use fug_types::{ToolError, ToolSchema};
/// use serde_json::Value;
///
/// struct EchoTool;
///
/// #[async_trait]
/// impl Tool for EchoTool {
///     type Args = Value;
///     type Details = Value;
///
///     fn name(&self) -> &str { "echo" }
///     fn schema(&self) -> ToolSchema {
///         ToolSchema {
///             name: "echo".into(),
///             description: "echo".into(),
///             input_schema: "{}".into(),
///         }
///     }
///     async fn execute(
///         &self,
///         args: Self::Args,
///         _ctx: &ToolExecCtx<'_>,
///     ) -> Result<Self::Details, ToolError> {
///         Ok(args)
///     }
/// }
/// ```
#[async_trait]
pub trait Tool: Send + Sync + 'static {
    /// LLM 이 emit 한 JSON 을 deserialize 받을 typed args.
    ///
    /// `Serialize` 도 요구 — C2 Tool-Stage 의 `validate_args` 가 typed Args 를
    /// 정규화된 `serde_json::Value` 로 round-trip. hook view (`ToolCallView::
    /// args_json`) 가 *schema 통과한 정규화 JSON* 을 보도록 강제.
    type Args: serde::de::DeserializeOwned + serde::Serialize + Send + Sync;
    /// LLM 으로 직렬화될 결과.
    type Details: serde::Serialize + Send + Sync;

    /// registry 등록 시 사용되는 *유일 식별자*.
    fn name(&self) -> &str;

    /// LLM 에 노출할 schema.
    fn schema(&self) -> ToolSchema;

    /// cancel 안전성 — driver wrapper 가 등록 정책에 사용 (chat = Safe 만).
    fn cancel_safety(&self) -> CancelSafety {
        CancelSafety::Safe
    }

    /// typed 실행.
    async fn execute(
        &self,
        args: Self::Args,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError>;
}

/// kernel-internal *object-safe* tool — registry 가 `Box<dyn ErasedTool>` 로 보관.
///
/// `Tool` 의 generic associated type 을 *erase* 한 형태. raw JSON 입출력으로
/// 통일되어 `&dyn ErasedTool` dynamic dispatch 가능.
///
/// 사용자 코드는 보통 `Tool` 만 구현 — `ToolAdapter<T>` 가 자동 변환.
///
/// # Required practices
///
/// - 본 trait 을 *직접* 구현하지 않는다 — `Tool` 구현 + `ToolAdapter<T>` 가 표준
///   경로. 직접 구현은 *외부 API 호환 도구* (e.g. MCP) 어댑터에 한정.
/// - object-safe 유지 — generic / `Self` bound 추가하지 않는다.
#[async_trait]
pub trait ErasedTool: Send + Sync + 'static {
    /// registry 식별자.
    fn name(&self) -> &str;
    /// LLM 노출 schema.
    fn schema(&self) -> ToolSchema;
    /// cancel 안전성.
    fn cancel_safety(&self) -> CancelSafety;
    /// raw JSON args 의 *schema 검증* — typed `T::Args` 로 deserialize 가능한지
    /// 확인 후 정규화된 `serde_json::Value` round-trip 반환. C2 Tool-Stage 진입점.
    ///
    /// 실패 시 `ToolError::InvalidArgs`. 본 메서드는 *execute 와 독립* — C3
    /// `before_tool` hook 이 *schema 검증을 통과한 args* 만 보도록 C2 에서 호출.
    fn validate_args(&self, raw: &str) -> Result<serde_json::Value, ToolError>;
    /// 이미 검증된 `Value` args 로 도구 실행 — C4 Tool-Stage 의 hot path.
    ///
    /// `validate_args` 가 통과시킨 정규화 Value 를 *재직렬화/재파싱 없이* 그대로 받는다.
    ///
    /// # Required practices
    ///
    /// - 호출자는 `validate_args` 또는 `ValidatedCall<Value>` typestate 를 거쳐
    ///   *검증된 Value* 만 전달. 미검증 Value 전달 시 *Execution error* 데이터화
    ///   (panic 아님).
    /// - `args` 는 *self 소비* 형태로 move — 호출 후 호출자가 args 보유 안 함.
    async fn execute_erased_value(
        &self,
        args: serde_json::Value,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<serde_json::Value, ToolError>;
}

/// `Tool` 을 `ErasedTool` 로 변환하는 newtype.
///
/// 사용자는 보통 `ToolRegistry::register(my_tool)` 만 호출 — registry 안에서
/// 자동으로 `ToolAdapter(tool)` 로 감싸 `Box<dyn ErasedTool>` 로 저장.
///
/// 본 타입을 직접 노출하는 자리는 *외부 ErasedTool 어댑터* 와 *호환 boundary
/// 테스트* 정도.
///
/// # 예시 (시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// # use async_trait::async_trait;
/// # use fug_kernel::{Tool, ToolAdapter, ErasedTool, ToolExecCtx};
/// # use fug_types::{ToolError, ToolSchema};
/// # use serde_json::Value;
/// # struct EchoTool;
/// # #[async_trait]
/// # impl Tool for EchoTool {
/// #     type Args = Value;
/// #     type Details = Value;
/// #     fn name(&self) -> &str { "echo" }
/// #     fn schema(&self) -> ToolSchema {
/// #         ToolSchema { name: "echo".into(), description: "".into(), input_schema: "{}".into() }
/// #     }
/// #     async fn execute(&self, args: Self::Args, _ctx: &ToolExecCtx<'_>)
/// #         -> Result<Self::Details, ToolError> { Ok(args) }
/// # }
/// let adapter = ToolAdapter(EchoTool);
/// let erased: &dyn ErasedTool = &adapter;
/// let _ = erased.name();
/// ```
pub struct ToolAdapter<T: Tool>(pub T);

#[async_trait]
impl<T: Tool> ErasedTool for ToolAdapter<T> {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn schema(&self) -> ToolSchema {
        self.0.schema()
    }

    fn cancel_safety(&self) -> CancelSafety {
        self.0.cancel_safety()
    }

    fn validate_args(&self, raw: &str) -> Result<serde_json::Value, ToolError> {
        let args: T::Args = serde_json::from_str(raw)
            .map_err(|e| ToolError::InvalidArgs { msg: e.to_string() })?;
        serde_json::to_value(args)
            .map_err(|e| ToolError::InvalidArgs { msg: e.to_string() })
    }

    async fn execute_erased_value(
        &self,
        args: serde_json::Value,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<serde_json::Value, ToolError> {
        // typestate 위반 (호출자가 미검증 Value 전달) 시 *internal invariant breach*.
        // serde 내부 어휘 (e.g. "invalid type: string ...") 는 LLM wire 노출 안정성에
        // 부적합 — implementation-agnostic 고정 문구로 차단. raw error 는 정상 흐름에
        // 미도달이라 디버깅 의존 0 (도달 = caller bug, test 가 catch).
        let typed: T::Args = serde_json::from_value(args).map_err(|_| ToolError::Execution {
            msg: "internal: validated args type mismatch".to_string(),
        })?;
        let details = self.0.execute(typed, ctx).await?;
        serde_json::to_value(details).map_err(|e| ToolError::Execution { msg: e.to_string() })
    }
}

/// `Tool::execute` 호출 시 전달되는 *실행 컨텍스트*.
///
/// `#[non_exhaustive]` — 후속 필드 (deadline 시작 시각, hook ctx 참조 등) 추가가
/// 외부 crate 비파괴.
///
/// # 예시
///
/// ```rust,no_run
/// use tokio_util::sync::CancellationToken;
/// use fug_kernel::ToolExecCtx;
/// use fug_types::ToolCallId;
///
/// let cancel = CancellationToken::new();
/// let id = ToolCallId("call_1".into());
/// let ctx = ToolExecCtx::new(&cancel, &id);
/// assert!(!ctx.cancel.is_cancelled());
/// ```
#[non_exhaustive]
pub struct ToolExecCtx<'a> {
    /// abort 신호 — 도구가 honor 해야 함.
    pub cancel: &'a CancellationToken,
    /// 현재 호출의 식별자 — ToolResult 와의 매칭.
    pub tool_call_id: &'a ToolCallId,
}

impl<'a> ToolExecCtx<'a> {
    /// 기본 진입점 — `#[non_exhaustive]` 우회용 생성자.
    pub fn new(cancel: &'a CancellationToken, tool_call_id: &'a ToolCallId) -> Self {
        Self {
            cancel,
            tool_call_id,
        }
    }
}

/// 정책 검증 없는 *base* tool registry.
///
/// `register<T: Tool>` 은 *어떤 cancel safety 든 받아들임* — driver wrapper
/// (`ChatToolRegistry` 등 η/θ-1) 가 정책을 얹어 감싼다 (08-deferred 항목 5).
///
/// `HashMap<String, Box<dyn ErasedTool>>` — name 으로 lookup, dynamic dispatch.
///
/// # 예시
///
/// ```rust,no_run
/// # use async_trait::async_trait;
/// # use fug_kernel::{Tool, ToolRegistry, ToolExecCtx};
/// # use fug_types::{ToolError, ToolSchema};
/// # use serde_json::Value;
/// # struct EchoTool;
/// # #[async_trait]
/// # impl Tool for EchoTool {
/// #     type Args = Value;
/// #     type Details = Value;
/// #     fn name(&self) -> &str { "echo" }
/// #     fn schema(&self) -> ToolSchema {
/// #         ToolSchema { name: "echo".into(), description: "".into(), input_schema: "{}".into() }
/// #     }
/// #     async fn execute(&self, args: Self::Args, _ctx: &ToolExecCtx<'_>)
/// #         -> Result<Self::Details, ToolError> { Ok(args) }
/// # }
/// let mut registry = ToolRegistry::new();
/// registry.register(EchoTool);
/// assert!(registry.find("echo").is_some());
/// assert!(registry.find("missing").is_none());
/// ```
pub struct ToolRegistry {
    tools: HashMap<String, Box<dyn ErasedTool>>,
}

impl ToolRegistry {
    /// 빈 registry.
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
        }
    }

    /// tool 을 자동으로 `ToolAdapter` 로 감싸 등록. 정책 검증 *없음*.
    ///
    /// 같은 name 중복 등록 시 *덮어쓰기* — 정책은 wrapper 책임.
    pub fn register<T: Tool>(&mut self, tool: T) {
        let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(tool));
        let key = erased.name().to_string();
        self.tools.insert(key, erased);
    }

    /// 이미 `Box<dyn ErasedTool>` 으로 erase 된 tool 등록. MCP 어댑터 (FUG-65)
    /// 등 *런타임 schema* tool 의 진입 자리. compile-time `Tool` impl 은
    /// [`Self::register`] 가 자동 `ToolAdapter` wrap.
    ///
    /// 같은 name 중복 등록 시 *덮어쓰기* — 정책은 wrapper 책임.
    pub fn register_erased(&mut self, tool: Box<dyn ErasedTool>) {
        let key = tool.name().to_string();
        self.tools.insert(key, tool);
    }

    /// name 으로 lookup. `&dyn ErasedTool` 반환 — stage 가 raw JSON 으로 호출.
    pub fn find(&self, name: &str) -> Option<&dyn ErasedTool> {
        self.tools.get(name).map(Box::as_ref)
    }

    /// 등록된 tool 개수 — 테스트/디버깅 보조.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// 비었는지 여부.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// 등록된 모든 도구의 `ToolSchema` 를 수집해 vec 으로 반환.
    ///
    /// B2 `prepare_llm_context` 가 `LlmRequest.tools` 합성 시 호출하는 진입점
    /// (FUG-83). 등록 자리 0 건 시 빈 vec — wire 의 `tools` 필드 부재 (legacy
    /// 동등). 순회 순서는 `HashMap` unstable — 호출자는 *순서 의존 금지*.
    ///
    /// # 예시
    ///
    /// ```rust,no_run
    /// # use async_trait::async_trait;
    /// # use fug_kernel::{Tool, ToolRegistry, ToolExecCtx};
    /// # use fug_types::{ToolError, ToolSchema};
    /// # use serde_json::Value;
    /// # struct EchoTool;
    /// # #[async_trait]
    /// # impl Tool for EchoTool {
    /// #     type Args = Value;
    /// #     type Details = Value;
    /// #     fn name(&self) -> &str { "echo" }
    /// #     fn schema(&self) -> ToolSchema {
    /// #         ToolSchema { name: "echo".into(), description: "".into(), input_schema: "{}".into() }
    /// #     }
    /// #     async fn execute(&self, args: Self::Args, _ctx: &ToolExecCtx<'_>)
    /// #         -> Result<Self::Details, ToolError> { Ok(args) }
    /// # }
    /// let mut registry = ToolRegistry::new();
    /// registry.register(EchoTool);
    /// let schemas = registry.schemas();
    /// assert_eq!(1, schemas.len());
    /// ```
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools.values().map(|tool| tool.schema()).collect()
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// driver wrapper (`ChatToolRegistry` / `TaskToolRegistry`) 가 정책 검증 시
/// 반환할 에러 — η/θ-1 진입 시 본격 사용.
///
/// `#[non_exhaustive]` — 후속 정책 위반 종류 추가가 외부 crate 비파괴.
///
/// 본 task 에서는 *시드 1 variant* — `UnsafeNotAllowed` (chat driver 가
/// `CancelSafety::Unsafe` 도구 등록 거부 시).
///
/// # 예시
///
/// ```
/// use fug_kernel::ToolRegistryError;
///
/// let err = ToolRegistryError::UnsafeNotAllowed { tool_name: "bash".into() };
/// assert!(matches!(err, ToolRegistryError::UnsafeNotAllowed { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolRegistryError {
    /// chat driver 가 Unsafe/RequiresCleanup 도구 등록 거부.
    UnsafeNotAllowed {
        /// 거부된 tool 의 name.
        tool_name: String,
    },
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use rstest::rstest;
    use serde_json::{json, Value};
    use tokio_util::sync::CancellationToken;

    use fug_types::ToolCallId;

    use crate::testing::fresh_exec_pair;

    use super::*;

    struct EchoTool;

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

    struct UnsafeTool;

    #[async_trait]
    impl Tool for UnsafeTool {
        type Args = ();
        type Details = ();

        fn name(&self) -> &str {
            "unsafe"
        }

        fn schema(&self) -> ToolSchema {
            ToolSchema {
                name: "unsafe".into(),
                description: "".into(),
                input_schema: "{}".into(),
            }
        }

        fn cancel_safety(&self) -> CancelSafety {
            CancelSafety::Unsafe
        }

        async fn execute(
            &self,
            _args: Self::Args,
            _ctx: &ToolExecCtx<'_>,
        ) -> Result<Self::Details, ToolError> {
            Ok(())
        }
    }

    #[rstest]
    fn tool_exec_ctx_new_exposes_inputs() {
        // arrange
        let cancel = CancellationToken::new();
        let id = ToolCallId("c1".into());

        // act
        let ctx = ToolExecCtx::new(&cancel, &id);

        // assert
        assert!(!ctx.cancel.is_cancelled());
        assert_eq!("c1", ctx.tool_call_id.0);
    }

    #[rstest]
    fn tool_registry_new_is_empty() {
        // act
        let registry = ToolRegistry::new();

        // assert
        assert!(registry.is_empty());
        assert_eq!(0, registry.len());
        assert!(registry.find("echo").is_none());
    }

    #[rstest]
    fn tool_registry_register_inserts_with_tool_name() {
        // arrange
        let mut registry = ToolRegistry::new();

        // act
        registry.register(EchoTool);

        // assert
        assert_eq!(1, registry.len());
        let found = registry.find("echo").expect("echo should be registered");
        assert_eq!("echo", found.name());
        assert_eq!(CancelSafety::Safe, found.cancel_safety());
    }

    #[rstest]
    fn tool_registry_register_erased_inserts_boxed_tool() {
        // arrange — MCP 어댑터 (FUG-65) 의 *Box<dyn ErasedTool>* 진입 경로 회귀.
        let mut registry = ToolRegistry::new();
        let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

        // act
        registry.register_erased(erased);

        // assert
        assert_eq!(1, registry.len());
        let found = registry.find("echo").expect("erased echo registered");
        assert_eq!("echo", found.name());
    }

    #[rstest]
    fn tool_registry_register_erased_overwrites_on_duplicate_name() {
        // arrange — base registry 는 정책 검증 없음 (라인 295 doc 정합).
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);
        let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));

        // act — 같은 name 으로 register_erased 호출 시 *덮어쓰기* (정책 부재).
        registry.register_erased(erased);

        // assert — 1 entry 유지 (덮어쓰기, 신규 entry 가 아님).
        assert_eq!(1, registry.len());
    }

    #[rstest]
    fn tool_registry_base_accepts_unsafe_without_policy() {
        // arrange — base registry 는 정책 검증 없음 (08-deferred 항목 5)
        let mut registry = ToolRegistry::new();

        // act
        registry.register(UnsafeTool);

        // assert
        let found = registry.find("unsafe").expect("unsafe should be registered");
        assert_eq!(CancelSafety::Unsafe, found.cancel_safety());
    }

    #[rstest]
    fn tool_registry_schemas_empty_registry_returns_empty_vec() {
        // FUG-83: B2 prepare_llm_context 가 `LlmRequest.tools` 합성 시 호출하는
        // 진입점 — 등록 0 건 시 wire 의 `tools` 필드 부재 (legacy 동등) 보장.
        // arrange
        let registry = ToolRegistry::new();

        // act
        let schemas = registry.schemas();

        // assert
        assert!(schemas.is_empty());
    }

    #[rstest]
    fn tool_registry_schemas_collects_all_registered_tools() {
        // FUG-83: 2 도구 등록 후 schemas() 가 *둘 다* 도달. HashMap 순회 순서가
        // unstable 이라 *set 비교* 로 회귀 (vec 순서 의존 금지).
        // arrange
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);
        registry.register(UnsafeTool);

        // act
        let schemas = registry.schemas();

        // assert
        assert_eq!(2, schemas.len());
        let names: std::collections::HashSet<&str> =
            schemas.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains("echo"));
        assert!(names.contains("unsafe"));
    }

    #[rstest]
    fn tool_registry_schemas_includes_erased_registered_tools() {
        // FUG-83 + FUG-65: `register_erased` (MCP 어댑터) 경로도 schemas() 진입.
        // arrange
        let mut registry = ToolRegistry::new();
        let erased: Box<dyn ErasedTool> = Box::new(ToolAdapter(EchoTool));
        registry.register_erased(erased);

        // act
        let schemas = registry.schemas();

        // assert
        assert_eq!(1, schemas.len());
        assert_eq!("echo", schemas[0].name);
    }

    // validate_args / execute_erased_value 회귀용 typed tool.
    struct StrictU32Tool;
    #[async_trait]
    impl Tool for StrictU32Tool {
        type Args = u32;
        type Details = u32;
        fn name(&self) -> &str {
            "strict-u32"
        }
        fn schema(&self) -> ToolSchema {
            ToolSchema {
                name: "strict-u32".into(),
                description: "".into(),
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

    #[rstest]
    fn tool_adapter_validate_args_round_trips_typed_args() {
        // arrange — typed Args = u32. raw "42" 가 from_str<u32> 통과 후 Value(42) 로 round-trip.
        let adapter = ToolAdapter(StrictU32Tool);
        let erased: &dyn ErasedTool = &adapter;

        // act
        let value = erased
            .validate_args("42")
            .expect("valid u32 JSON should round-trip");

        // assert — Number(42) 형태. Value(u32) 직렬화는 Number 로.
        assert_eq!(json!(42u32), value);
    }

    #[rstest]
    fn tool_adapter_validate_args_returns_invalid_args_on_malformed() {
        // arrange — String JSON 을 u32 Args 로 from_str 시 실패.
        let adapter = ToolAdapter(StrictU32Tool);
        let erased: &dyn ErasedTool = &adapter;

        // act
        let result = erased.validate_args(r#""not a number""#);

        // assert
        assert!(matches!(result, Err(ToolError::InvalidArgs { .. })));
    }

    #[tokio::test]
    async fn tool_adapter_execute_erased_value_roundtrips_typed_args() {
        // arrange — typed Args = u32. Value(42) → from_value::<u32> → execute → to_value.
        let adapter = ToolAdapter(StrictU32Tool);
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);
        let erased: &dyn ErasedTool = &adapter;

        // act
        let result = erased
            .execute_erased_value(json!(42u32), &ctx)
            .await
            .expect("valid Value should round-trip");

        // assert — StrictU32Tool 이 args 그대로 반환.
        assert_eq!(json!(42u32), result);
    }

    #[tokio::test]
    async fn tool_adapter_execute_erased_value_returns_execution_error_on_from_value_failure() {
        // arrange — String Value 를 u32 Args 로 from_value 시 실패 — caller 의
        // typestate 위반 (미검증 Value 전달) 시 errors-as-data 데이터화 회귀.
        let adapter = ToolAdapter(StrictU32Tool);
        let (cancel, id) = fresh_exec_pair("c1");
        let ctx = ToolExecCtx::new(&cancel, &id);
        let erased: &dyn ErasedTool = &adapter;

        // act
        let result = erased
            .execute_erased_value(json!("not a number"), &ctx)
            .await;

        // assert — Execution variant + 고정 문구. serde 내부 어휘 (e.g. "invalid type")
        // 가 wire 에 *노출 안 됨* 보장 — implementation-agnostic 메시지 회귀.
        match result {
            Err(ToolError::Execution { msg }) => {
                assert_eq!("internal: validated args type mismatch", msg);
            }
            other => panic!("expected Err(Execution), got {other:?}"),
        }
    }

    #[rstest]
    fn tool_registry_error_unsafe_not_allowed_full_equality() {
        // arrange
        let expected = ToolRegistryError::UnsafeNotAllowed {
            tool_name: "bash".into(),
        };

        // act
        let actual = expected.clone();

        // assert
        assert_eq!(expected, actual);
    }
}
