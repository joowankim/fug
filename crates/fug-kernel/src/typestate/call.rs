//! Tool 호출의 3 단계 typestate (I9).
//!
//! - `UnvalidatedCall`: LLM stream 에서 갓 추출. pub fields — kernel 이
//!   *자유 생성*.
//! - `ValidatedCall<A>`: schema 검증 통과. `#[non_exhaustive]` 로 외부
//!   struct literal 차단 — `UnvalidatedCall::validate()` 만이 유일 진입점.
//! - `PermittedCall<A>`: 권한 hook 통과. 마찬가지로 외부 생성 차단 —
//!   `ValidatedCall<A>::check_permission()` 만이 유일 진입점.
//!
//! tool_call_id 는 *본 typestate 밖* 에서 흐름 — `ToolExecCtx<'a>` 가 들고
//! 있고, `Tool::execute` 시점에 ctx 로 전달 (concept 04-stages.md C 단계 표).
//!
//! # 패턴 선택 — `#[non_exhaustive]` + pub fields (private inner 변종)
//!
//! `data-types.md` 의 표준 typestate 권장은 *private inner* (e.g. `Committed
//! <M>(M)`) — 외부 *생성 + 읽기* 둘 다 차단. 본 typestate 는 *외부 읽기 허용*
//! 이 기능 요구사항:
//!
//! - hook / stage 가 `call.tool_name` / `call.args` 직접 접근 — getter
//!   보일러플레이트 회피.
//! - private inner 패턴이면 `tool_name()` / `args()` 등 getter 필요.
//! - `#[non_exhaustive]` + pub fields 는 *생성만 차단, 읽기 허용* — 본
//!   케이스 의도와 정확 정합.
//!
//! 두 패턴 모두 *외부 생성 차단* 의 typestate 목적 달성. 컨벤션의
//! `BAD: 중복` 예시 (`#[non_exhaustive] + private inner` 동시 사용) 는
//! *둘 중 하나로 충분* 의 의미 — 본 케이스는 `#[non_exhaustive]` 단독 사용.

/// LLM stream 에서 갓 추출된 *검증 전* tool 호출.
///
/// `tool_name` 은 registry 에 등록되어 있어야 함 (C1 resolve). `raw_args`
/// 는 LLM 이 emit 한 *문자열 형태 JSON* — schema 검증 전이라 untyped.
///
/// pub fields — kernel 이 LLM stream 처리 중 자유 생성. typestate 의
/// *유일한 외부 생성 가능 시점*.
///
/// # Required practices
///
/// - 본 타입에 `execute` 메서드를 *추가하지 않는다* — 검증/권한 단계를 건너뛴
///   호출이 컴파일 안 되도록 막는 것이 chain 2 의 핵심. 유일 transition 메서드는
///   `validate()` (C2 진입점).
/// - `tool_name` / `raw_args` 외 필드 추가는 *kernel 내부 호환* 영향이
///   있으므로 별 task 로.
///
/// # 예시
///
/// ```
/// use fug_kernel::UnvalidatedCall;
///
/// let call = UnvalidatedCall {
///     tool_name: "search".into(),
///     raw_args: r#"{"q":"rust"}"#.into(),
/// };
/// assert_eq!("search", call.tool_name);
/// ```
///
/// `execute` 부재 증명 — 검증 단계 건너뛴 실행이 *컴파일 안 됨*:
///
/// ```compile_fail
/// use fug_kernel::UnvalidatedCall;
///
/// let call = UnvalidatedCall {
///     tool_name: "search".into(),
///     raw_args: "{}".into(),
/// };
/// // execute 메서드가 *애초에 없음* — typestate chain 2 enforce.
/// let _ = call.execute();
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnvalidatedCall {
    /// registry 에 등록된 tool 이름.
    pub tool_name: String,
    /// LLM 이 emit 한 raw JSON arguments — schema 검증 전.
    pub raw_args: String,
}

/// schema 검증을 통과한 *typed* tool 호출.
///
/// `A` 는 Tool 의 associated `Args` 타입 — `serde::de::DeserializeOwned`.
///
/// `#[non_exhaustive]` — 외부 crate 는 struct literal 작성 불가 (E0639).
/// 유일 진입점은 `UnvalidatedCall::validate()`.
///
/// 본 타입에 `#[non_exhaustive]` 를 부착하는 *진짜 이유* 는 "후속 필드 추가의
/// 비파괴" 보다 *외부 생성 차단* — 즉 typestate 의 invariant. 결과적으로 후속
/// 필드 추가도 nondisruptive 라 일석이조.
///
/// # Required practices
///
/// - `#[non_exhaustive]` 를 *제거하지 않는다* — 외부 생성 차단의 핵심.
/// - `execute` 메서드를 직접 *추가하지 않는다* — 권한 hook 단계를 건너뛴
///   호출이 컴파일 안 되도록. 실행 진입점은 `PermittedCall<A>::execute()`.
///
/// # 예시 (시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use fug_kernel::ValidatedCall;
///
/// fn read<A>(call: &ValidatedCall<A>) {
///     // pub fields 는 외부 읽기 가능.
///     let _ = &call.tool_name;
///     let _ = &call.args;
/// }
/// ```
///
/// 외부 struct literal 차단 증명:
///
/// ```compile_fail
/// use fug_kernel::ValidatedCall;
///
/// // #[non_exhaustive] 가 외부 struct literal 차단 — 컴파일 에러 (E0639).
/// let _ = ValidatedCall::<()> {
///     tool_name: "x".into(),
///     args: (),
/// };
/// ```
///
/// `execute` 부재 증명 — 권한 hook 단계를 건너뛴 실행이 *컴파일 안 됨* (I9):
///
/// ```compile_fail
/// use fug_kernel::ValidatedCall;
///
/// fn run<A>(call: ValidatedCall<A>) {
///     // execute 메서드는 PermittedCall<A> 에만 — ValidatedCall 에 *부재* (I9).
///     let _ = call.execute();
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ValidatedCall<A> {
    /// registry 에 등록된 tool 이름.
    pub tool_name: String,
    /// schema 검증을 통과한 typed args.
    pub args: A,
}

/// 권한 hook 을 통과한 tool 호출 — 실행 직전 상태.
///
/// `tool_name` 은 `ValidatedCall<A>` 에서 *드롭됨* — 실행 시점에는 이미
/// `Tool` 구현체 자체 (`T::execute(args)`) 에서 알려진 정보라 중복 제거.
/// `tool_call_id` 는 `ToolExecCtx<'a>` 가 별도로 전달.
///
/// `#[non_exhaustive]` — 외부 crate 는 struct literal 작성 불가 (E0639).
/// 유일 진입점은 `ValidatedCall<A>::check_permission()`.
///
/// # Required practices
///
/// - `#[non_exhaustive]` 를 *제거하지 않는다*.
/// - 실행 진입점 `execute` 는 *self 소비* 형태 (다중 실행 차단).
///
/// # 예시 (시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use fug_kernel::PermittedCall;
///
/// fn read<A>(call: &PermittedCall<A>) {
///     let _ = &call.args;
/// }
/// ```
///
/// 외부 struct literal 차단 증명:
///
/// ```compile_fail
/// use fug_kernel::PermittedCall;
///
/// let _ = PermittedCall::<()> { args: () };
/// ```
///
/// `check_permission` 부재 증명 — 권한 hook 을 *재실행* 하려는 시도가 *컴파일
/// 안 됨* (I9 — 권한 통과 후 다시 검증 = self-소비 자체 단계 우회):
///
/// ```compile_fail
/// use fug_kernel::PermittedCall;
///
/// fn run<A>(call: PermittedCall<A>) {
///     // check_permission 메서드는 ValidatedCall<Value> 에만 — PermittedCall 에 *부재*.
///     let _ = call.check_permission();
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PermittedCall<A> {
    /// 권한 검증 통과한 typed args.
    pub args: A,
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;

    #[fixture]
    fn raw_call() -> UnvalidatedCall {
        UnvalidatedCall {
            tool_name: "search".into(),
            raw_args: r#"{"q":"rust"}"#.into(),
        }
    }

    #[rstest]
    fn unvalidated_call_full_equality(raw_call: UnvalidatedCall) {
        // arrange
        let expected = raw_call.clone();

        // act
        let actual = raw_call;

        // assert
        assert_eq!(expected, actual);
    }

    #[rstest]
    fn unvalidated_call_holds_provided_fields(raw_call: UnvalidatedCall) {
        // act + assert
        assert_eq!("search", raw_call.tool_name);
        assert_eq!(r#"{"q":"rust"}"#, raw_call.raw_args);
    }

    // ValidatedCall / PermittedCall 은 외부 생성 차단되므로 *자기 모듈 안에서만*
    // 인스턴스화 가능 — 본 테스트가 내부 생성이 동작함을 회귀로 확인.
    // (외부 차단 증명은 doctest `compile_fail` 블록.)
    #[rstest]
    fn validated_call_internal_construction_works() {
        // arrange + act — 자기 crate 안이라 #[non_exhaustive] 가 막지 않음.
        let call = ValidatedCall {
            tool_name: "search".into(),
            args: 42u32,
        };

        // assert
        assert_eq!("search", call.tool_name);
        assert_eq!(42, call.args);
    }

    #[rstest]
    fn permitted_call_internal_construction_works() {
        // arrange + act
        let call = PermittedCall {
            args: "abc".to_string(),
        };

        // assert
        assert_eq!("abc", call.args);
    }
}
