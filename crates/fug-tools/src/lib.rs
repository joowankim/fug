//! `fug-tools` — *fug 가 제공하는 builtin Tool 모음* crate.
//!
//! `fug_kernel::Tool` impl 의 *reference 자리*. 각 sub-module 이 *하나의 Tool 군*
//! 을 담당 — application (chat-cli / task-cli / 외부 사용자) 이 *필요한 sub-module
//! 만 import* 해서 자기 registry 에 등록.
//!
//! # sub-module
//!
//! - [`subagent`] — fork = sub-agent spawn Tool. loop-agnostic.
//! - [`bash`] — shell 명령 실행 Tool. `cancel_safety = Unsafe`.
//! - [`read`] — 파일 읽기 Tool. `cancel_safety = Safe`.
//! - [`write`] — 파일 쓰기 Tool. `cancel_safety = Unsafe`.
//! - [`edit`] — 파일 부분 치환 Tool. `cancel_safety = Unsafe`.
//! - [`mcp`] — Model Context Protocol client wrapper (FUG-62). 외부 MCP server
//!   의 tool 표면을 `ErasedTool` 어댑터로 변환. stdio + HTTP streamable
//!   transport + OAuth/bearer auth. `cancel_safety = Unsafe` (외부 서버 동작
//!   불투명).
//!
//! # 책임 분배
//!
//! 본 crate = *Tool impl 만* (ground-truth § 3 *얕은 책임*). default registration /
//! permission gate / sandbox / MCP 합류 자리는 *application 측* 위임:
//!
//! - **permission gate** — chat 측은 `ChatBehavior::before_tool` slot (η-2b,
//!   FUG-30) — chat-cli 등 application 이 자기 정책 (예: bash 명령 allowlist) 을
//!   그 자리에 박는다. task 측은 *별 Behavior trait 부재* — `TaskHooks::before_tool`
//!   의 *kernel default* (모두 통과) 가 자연 자리. application 이 자기 TaskHooks
//!   impl 안 override.
//! - **default registration** — chat-cli / task-cli 의 default tool set 자리.
//!   별 task (L6).
//! - **MCP wrapper** — 본 crate 의 [`mcp`] sub-module (FUG-62). 데이터 구조 +
//!   server lifecycle + tool 어댑터까지. `.mcp.json` 자동 register 는 FUG-65.
//!
//! # 토큰 효율 자리
//!
//! `bash` 의 stdout/stderr + `read` 의 file content 자리 = *전체 raw* 시 LLM context
//! 폭발. 본 crate 가 *합리 default truncate* (head + tail + marker) 자동 적용 —
//! 모든 호출자 자연 합류. *추가 정책* (skill 별 한계 / spill to file 등) 은
//! application scope.
//!
//! # 신규 Tool 진입 자리
//!
//! 신규 sub-module 추가 시:
//! 1. `src/<name>.rs` 또는 `src/<name>/mod.rs` 신규
//! 2. `pub mod <name>;` 본 lib.rs 안 선언
//! 3. `#[cfg(test)] mod tests` — 실 process / 실 FS unit test
//! 4. wire struct (`*Args` / `*Output`) 자리 `#[non_exhaustive]` + `pub fn new()`
//!    constructor — *field 추가 비파괴 진화* 자리 + *외부 사용자 literal 차단*
//!    자리 (data-types.md § non_exhaustive 정합)
//! 5. `static SCHEMA: LazyLock<ToolSchema>` 자리 — `schema_for!` macro 자리 *type
//!    ident 자리 요구* 라 generic 함수 자리 자연 불가 → *불가피한 boilerplate*
//!    자리. 일반화 helper (`define_tool_schema!` macro 자연) 자리는 Future Work
//! 6. 외부 system error 자리 `ToolError::execution(format!("..."))` helper 자리
//!    활용 — fug-types `ToolError::execution()` constructor 자리 정합
//! 7. README § builtin tool 표 entry 추가

pub mod bash;
pub mod edit;
pub mod mcp;
pub mod read;
pub mod subagent;
pub mod write;

mod truncate;
