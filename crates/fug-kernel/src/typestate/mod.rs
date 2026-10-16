//! Tool 실행의 typestate chain (chain 2 — I9 enforce).
//!
//! `UnvalidatedCall → ValidatedCall<A> → PermittedCall<A>` 세 상태를 별도
//! 타입으로 인코딩한다. 각 transition 은 *self 소비 메서드* — 검증/권한/실행
//! 단계를 건너뛴 호출이 *컴파일 안 됨* 으로 강제.
//!
//! ζ-3 에선 *타입 자리만* 정의. transition 메서드 (`validate` /
//! `check_permission` / `execute`) 는 ζ-5a 진입 시 도입.

pub mod call;
