//! fug 의 순수 타입 정의 — 메시지, 이벤트, 종료 enum 등. 의존 0 (기본).
//! floor 1 어느 crate 든 *데이터 모양* 을 공유하기 위한 자리. 함수/I/O 없음.
//!
//! # Features
//!
//! - `serde` (η-2c, optional, off by default) — transcript 진입 타입에 serde
//!   `Serialize`/`Deserialize` 도입. 활성 소비자: `fug-jsonl-persister`. 기본 빌드
//!   *외부 의존 0* 정신 보존 (R-check `cargo tree -p fug-types`).
//!
//!   `Committed<M>` 는 **`Serialize` 만** — `Deserialize` *의도적 부재* 로
//!   private-constructor invariant 보존 (외부 진입은 `Partial::commit()` 유일).

pub mod commit;
pub mod content;
pub mod custom;
pub mod event;
pub mod ids;
pub mod llm;
pub mod message;
pub mod provider;
pub mod session;
pub mod stop;
pub mod tool;

pub use commit::{Committed, Partial};
pub use content::{
    ContentBlock, ReasoningContextBlock, ReasoningTraceBlock, TextBlock, ToolCallBlock,
};
pub use custom::{CustomMsg, NoCustom};
pub use event::{AgentEvent, MessageRef};
pub use ids::{MessageId, ToolCallId};
pub use llm::{LlmContent, LlmMessage, LlmRequest, ThinkingLevel};
pub use message::{AgentMessage, AssistantMessage, LlmStopReason, Usage};
pub use provider::ProviderId;
pub use session::SessionId;
pub use stop::Stop;
pub use tool::{
    BlockReason, CancelSafety, ToolError, ToolOutcome, ToolResult, ToolResultOverride, ToolSchema,
};
