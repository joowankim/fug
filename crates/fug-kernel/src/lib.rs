//! fug floor 1의 actor + stages + port traits. invariant 강제, 외부 의존 격리, 종료 enum
//! 처리, 단일 actor task race-free 처리를 *깊이* 책임진다. retry/compaction/UI 등 상위
//! floor 책임은 *포함하지 않는다* (ground-truth § 3). ζ-3부터 본격 채움.

pub mod actor;
pub mod clock;
pub mod command;
pub mod config;
pub mod handle;
pub mod hooks;
pub mod llm;
pub mod persist_error;
pub mod persister;
pub mod stage;
pub mod state;
pub mod testing;
pub mod tool;
pub mod typestate;
pub mod usage;

pub use actor::{KernelActor, KernelActorChannels};
pub use clock::Clock;
pub use command::{ConfigPatch, KernelCommand, ShutdownKind};
pub use config::{KernelConfig, ToolExecutionMode, DEFAULT_TOOL_EXECUTION};
pub use handle::{ActiveHandle, HandleBuilder, KernelHandle, ReadyHandle};
pub use hooks::{HookCtx, KernelHooks, ToolCallView};
pub use llm::{LlmClient, LlmError, LlmStreamEvent};
pub use persist_error::{default_handler, EprintlnHandler, PersistErrorHandler};
pub use persister::{CommitSaver, NoPersister, Persister, PersisterCommitSaver};
pub use stage::run::{finalize, run_a_pipeline, run_turn_loop, setup};
pub use stage::tool::{process_tool_call, ProcessToolCtx};
pub use stage::turn::run_turn;
pub use stage::{StageCtx, StageItem, StageResult};
pub use state::{FinalizedResult, Mailbox, RunOutcome, RunState};
pub use usage::TokenUsageState;
pub use testing::{
    fresh_exec_pair, fresh_process_env, fresh_usage_arc, ActorHarness, AllowHooks,
    BlockBeforeToolHooks, CaptureHandler, CommitsRx, EchoTool, EmptyLlm, EventsRx, HangingHooks,
    MockClock, MockLlm, MockTool, MultiTurnMockLlm, NoopHooks, StageHarness, StopAfterHooks,
};
pub use tool::{
    ErasedTool, Tool, ToolAdapter, ToolExecCtx, ToolRegistry, ToolRegistryError,
};
pub use typestate::call::{PermittedCall, UnvalidatedCall, ValidatedCall};
