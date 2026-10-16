//! fug-loop::chat — chat use case 의 *얇은 정책 wrapper*.
//!
//! ground-truth § 3 loop layer 의 3 본질 책임만 담당:
//!
//! 1. **Policy bundle** — `ChatHooks` (KernelHooks impl 5 method) + `ChatToolRegistry`
//!    (cancel_safety 강제).
//! 2. **Adapter selection** — `IdleChatBuilder` 가 llm / tools / clock / system_prompt /
//!    config 받아 kernel actor spawn.
//! 3. **Handle routing** — internal routing task 가 kernel events / commits / outcomes
//!    채널을 *chat 도메인 친화* `ChatEvent` 로 변환·재발행.
//!
//! 실 LLM adapter / persistence / slash command 는 η-2a~η-2d 진입 자리.
//! η-1 은 *D2 functional skeleton* — Mock LLM 만으로 e2e flow 완결 + typestate 강제.

pub mod active;
pub mod behavior;
pub mod builder;
pub mod compacting;
pub mod event;
pub mod hooks;
pub mod idle;
pub mod quit;
pub mod registry;
pub(crate) mod routing;
pub mod testing;

pub use active::{ActiveChat, FollowUpError, SteerError};
pub use behavior::{ChatBehavior, DefaultChatBehavior};
pub use builder::{IdleChatBuilder, NoLlm, SystemClock};
pub use compacting::CompactingBehavior;
pub use event::ChatEvent;
// PersistErrorHandler / EprintlnHandler 는 fug-kernel 의 source of truth (θ-2a,
// FUG-34 흡수). chat sub-module 에서 re-export 유지 —
// `use fug_loop::chat::{PersistErrorHandler, EprintlnHandler}` 통과.
pub use fug_kernel::{EprintlnHandler, PersistErrorHandler};
pub use hooks::ChatHooks;
pub use idle::IdleChat;
pub use quit::{QuitBehavior, QuitHandle};
pub use registry::{ChatToolRegistry, ChatToolRegistryError};
