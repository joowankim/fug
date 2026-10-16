//! `subagent` — loop-agnostic sub-agent spawn Tool 의 reference 구현.
//!
//! ground-truth § 1 "fork = sub-agent (도구로 표현, kernel API 아님)" 의 *실증*.
//! parent agent 가 또 다른 kernel 인스턴스 spawn → 독립 실행 → 결과 반환 의 Unix
//! fork 모델을 [`Tool`](fug_kernel::Tool) trait 으로 표현. kernel / loop 표면 추가 0
//! (단 fug-loop::task 의 `ActiveTask::cancel_handle()` 1 method 만 — parent
//! cancel → sub abort 전파 통로).
//!
//! # 진입점
//!
//! - [`SubAgentTool`] — `Tool` impl 본체. parent 의 `TaskToolRegistry` 또는
//!   `ChatToolRegistry` 에 등록 (FUG-55 이후 chat 도 허용).
//! - [`SubAgentFactory`] — *user 가 자기 sub-agent template (LLM / tools /
//!   system_prompt 등) 을 표현* 하는 trait. `SubAgentTool::new` 의 인자.
//! - [`SubAgentArgs`] / [`SubAgentResult`] — LLM wire schema.
//! - [`default_schema`] — `prompt: string` 1 field JSON Schema helper.
//!
//! # 등록 정책
//!
//! `SubAgentTool` 의 `cancel_safety` = `RequiresCleanup` *고정* — sub-agent abort 시
//! commits drain + cleanup tool grace 가 필요. 양 loop 의 registry 모두 허용
//! (FUG-55 이후 *registry 차원 Safe 만 강제* 폐기 — kernel C4 grace +
//! `KernelConfig.tool_deadline` 이 abort 안전성 처리, *application 측 정책* 은
//! `ChatBehavior::before_tool` slot 자리). *Tool trait 레벨 loop-agnostic,
//! registry 정책 양 loop 동일*.

mod args;
mod factory;
mod schema;
mod tool;

pub use args::{SubAgentArgs, SubAgentResult};
pub use factory::SubAgentFactory;
pub use schema::default_schema;
pub use tool::SubAgentTool;
