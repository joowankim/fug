//! fug-loop — chat / task use case 의 *얇은 정책 wrapper* 통합 crate.
//!
//! ground-truth § 3 loop layer 의 3 본질 책임만 담당:
//!
//! 1. **Policy bundle** — `*Hooks` (KernelHooks impl) + `*ToolRegistry`.
//! 2. **Adapter selection** — `Idle*Builder` 가 llm / tools / clock / system_prompt /
//!    config 받아 kernel actor spawn.
//! 3. **Handle routing** — internal routing task 가 kernel events / commits / outcomes
//!    채널을 *use case 도메인 친화* `*Event` 로 변환·재발행.
//!
//! 두 sub-module 는 *동일 shape 의 typestate / routing 패턴*. lifecycle 차이:
//! - [`chat`]: multi-turn, mid-run injection (steer/follow_up), --resume
//! - [`task`]: 1-shot, drain-before-outcome (heavy cleanup 강제), Extractor + TaskOutcome
//!
//! 외부 사용 — `fug_loop::chat::IdleChat` / `fug_loop::task::IdleTask` 패턴
//! (sub-module 노출). 두 sub-module 공유 builder marker (`NoLlm` / `SystemClock`)
//! 는 crate root 정의 + 각 sub-module 의 `builder` 에서 `pub use` re-export —
//! 외부 path `fug_loop::chat::NoLlm` / `fug_loop::task::NoLlm` 동작 유지.

use std::time::Instant;

use fug_kernel::{Clock, ErasedTool};

pub mod chat;
pub mod task;

/// chat / task ToolRegistry 의 *`register_erased` 메서드 공통 표면* (FUG-69 진입).
///
/// `ChatToolRegistry` / `TaskToolRegistry` 가 각자 동일 시그니처
/// (`register_erased(&mut self, Box<dyn ErasedTool>) -> Result<(), Self::Error>`)
/// 보유 자리 — application layer 의 *generic register helper* (fug `app/shared/mcp`
/// 의 `register_mcp_tools` / `register_mcp_server_tools`) 가 두 registry 동일 코드
/// 자리로 합성 가능.
///
/// orphan rule 정합 — trait 정의 자리 = fug-loop (registry type 같은 crate). 외부
/// (fug `app/shared/mcp` 등) 가 본 trait 만 *사용*.
///
/// `Error` associated type — 두 registry 의 *named* error type
/// (`ChatToolRegistryError` / `TaskToolRegistryError`) 보존. `Display` bound 만
/// 요구 — generic helper 가 warning 문자열로 format 자리.
pub trait RegisterErased {
    /// registry 의 duplicate-name / invariant 위배 자리 error type.
    type Error: std::fmt::Display;

    /// 이미 `Box<dyn ErasedTool>` 으로 erase 된 tool 등록. duplicate name 시
    /// `Err(Self::Error)`.
    ///
    /// # Errors
    ///
    /// registry 가 동일 tool name 이미 보유 시 `Self::Error` 의 *DuplicateName*
    /// variant.
    fn register_erased(&mut self, tool: Box<dyn ErasedTool>) -> Result<(), Self::Error>;
}

/// unset LLM marker — `LlmClient` 안 impl. `IdleChatBuilder::llm` /
/// `IdleTaskBuilder::llm` 호출 전까지 builder 가 이 marker 를 들고 있고,
/// `build` 는 `L: LlmClient` bound 일 때만 impl 되므로 *호출 자체 컴파일 에러*.
pub struct NoLlm;

/// production default clock — `std::time::Instant::now()` passthrough.
///
/// kernel 의 `MockClock` 은 *test-only* 결정적 시계라 production 부적합.
/// chat / task loop 의 builder default 자리.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::SystemClock;
/// use fug_kernel::Clock;
///
/// let a = SystemClock.now();
/// let b = SystemClock.now();
/// assert!(b >= a);
/// ```
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}
