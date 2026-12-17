//! fug-loop::task — task use case 의 *얇은 정책 wrapper*.
//!
//! ground-truth § 3 loop layer 의 3 본질 책임만 담당:
//!
//! 1. **Policy bundle** — `TaskHooks` (KernelHooks blanket impl, `convert_to_llm`
//!    override) + `TaskToolRegistry` (이름 중복 차단 *만* — cancel_safety 제한 없음,
//!    chat 과 차이).
//! 2. **Adapter selection** — `IdleTaskBuilder` 가 llm / tools / extractor /
//!    system_prompt / config / clock 받아 kernel actor spawn.
//! 3. **Handle routing** — internal routing task 가 kernel events / commits /
//!    outcomes 채널을 *task 도메인 친화* `TaskEvent` 로 변환·재발행 + outcome
//!    수신 시 `Extractor` 적용 → `TaskOutcome` 합성.
//!
//! 실 LLM adapter / persistence / heavy cleanup / sub-agent tool 는 θ-2a~θ-2b
//! 진입 자리. Persistence 는 Application 책임. θ-1 은 *D2 functional skeleton* —
//! Mock LLM 만으로 e2e flow 완결 + typestate 강제.
//!
//! chat sub-module 과 *동일 shape* 의 typestate / routing 패턴. 차이점:
//! - `resume()` 미제공 (per-run 모델)
//! - `steer()` / `follow_up()` 미제공 (cancellation-first)
//! - tool cancel_safety 제한 없음 (heavy cleanup 도구 허용)
//! - `Extractor` + `TaskOutcome` — outcome 후처리로 final text 추출

pub mod active;
pub mod builder;
pub mod event;
pub mod extractor;
pub mod hooks;
pub mod idle;
pub mod outcome;
pub mod registry;
pub(crate) mod routing;
pub mod testing;

pub use active::ActiveTask;
pub use builder::{IdleTaskBuilder, NoLlm, SystemClock};
pub use event::TaskEvent;
pub use extractor::{Extractor, LastAssistantTextExtractor};
pub use hooks::{TaskHooks, ToolGate};
pub use idle::IdleTask;
pub use outcome::TaskOutcome;
pub use registry::{TaskToolRegistry, TaskToolRegistryError};
