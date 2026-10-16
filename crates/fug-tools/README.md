# fug-tools

*fug 가 제공하는 builtin Tool 모음 crate*. 각 sub-module 이 *하나의 Tool 군* 을
담당 — application (chat-cli / task-cli / 외부 사용자) 이 *필요한 sub-module 만
import* 해서 자기 registry 에 등록.

ground-truth § 3 *얕은 책임, 깊은 보장* — 본 crate = *Tool impl 만*. permission
gate / sandbox / default registration / MCP 합류 자리는 *application 측*
(`ChatBehavior::before_tool` slot 등) 위임.

## sub-module

| Sub-module | Tool | cancel_safety | 자리 |
|---|---|---|---|
| [`subagent`](#subagent--sub-agent-spawn-tool) | `SubAgentTool<C>` | `RequiresCleanup` | fork = sub-agent (θ-2b, FUG-35). loop-agnostic. |
| [`bash`](#bash--shell-command) | `BashTool` | `Unsafe` | `sh -c <command>` single process (FUG-59). |
| [`read`](#read--file-read) | `ReadTool` | `Safe` | absolute path + offset/limit (FUG-59). |
| [`write`](#write--file-write) | `WriteTool` | `Unsafe` | overwrite 정책 (FUG-59). |
| [`edit`](#edit--file-edit) | `EditTool` | `Unsafe` | substring 단일 match 강제 (FUG-59). |
| [`mcp`](#mcp--model-context-protocol-client) | `McpTool` | `Unsafe` | MCP server wrapper (FUG-62). stdio + HTTP streamable + OAuth/bearer. |

## 토큰 효율 자리

`bash` 의 stdout/stderr + `read` 의 file content = *전체 raw* 시 LLM context 폭발.
본 crate 가 *합리 default truncate* (head + tail + marker) 자동 적용:

| Tool | head | tail | marker |
|---|---|---|---|
| `bash` (stdout) | 5KB | 5KB | `\n[... N bytes omitted ...]\n` |
| `bash` (stderr) | 5KB | 5KB | 동일 |
| `read` (content) | 25KB | 25KB | 동일 |

추가 정책 (skill 별 한계 / spill to file / 적응 자리 등) 은 *application scope*
(별 task — L9 후속).

## subagent — sub-agent spawn Tool

loop-agnostic *sub-agent spawn Tool* 의 reference 구현. ground-truth § 1 "fork =
sub-agent (도구로 표현, kernel API 아님)" 의 실증 자리.

parent agent 가 또 다른 kernel 인스턴스 spawn → 독립 실행 → 결과 반환 의 *Unix
fork 모델* 을 [`fug_kernel::Tool`] trait 으로 표현. kernel / loop 표면 추가 0 (단
`fug_loop::task::ActiveTask::cancel_handle()` 1 method 만 — parent cancel → sub
abort 전파 통로).

### 진입점

- `SubAgentTool<C>` — `Tool` impl 본체. parent 의 `TaskToolRegistry` 또는
  `ChatToolRegistry` (FUG-55 이후 허용) 에 등록.
- `SubAgentFactory<C>` — user 가 sub-agent template (LLM / tools / system_prompt
  등) 을 자기 struct 로 표현하는 async trait. 매 호출 fresh `IdleTask<C>` 생성.
- `SubAgentArgs` / `SubAgentResult` — LLM wire schema.
- `default_schema(name, description)` — `prompt: string` 1 field JSON Schema
  helper.

### 등록 정책

| Registry | cancel_safety::RequiresCleanup | 결과 |
|---|---|---|
| `fug_loop::task::TaskToolRegistry` | 허용 (T-9) | 등록 OK |
| `fug_loop::chat::ChatToolRegistry` | 허용 (FUG-55 이후, task 와 동일) | 등록 OK |

*loop-agnostic 의 진정한 의미는 `Tool` trait 레벨* — 두 loop 의 registry 가 같은
`Tool` 받음. FUG-55 이전 chat-loop 가 RequiresCleanup 거부 (= *알려진 제약*) 는
폐기 — registry 차원 강제 폐기 (kernel C4 grace + `KernelConfig.tool_deadline` 이
abort 안전성 처리). *application 측 permission gate* 는 `ChatBehavior::before_tool`
slot (η-2b) 자리.

### 패턴 1 — 단일 sub-agent

```rust,no_run
use std::sync::Arc;
use async_trait::async_trait;

use fug_kernel::EmptyLlm;
use fug_tools::subagent::{SubAgentFactory, SubAgentTool};
use fug_loop::task::{IdleTask, TaskToolRegistry};
use fug_types::NoCustom;

struct SearchFactory;

#[async_trait]
impl SubAgentFactory<NoCustom> for SearchFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        IdleTask::<NoCustom>::builder()
            .llm(EmptyLlm) // 실 사용: AnthropicLlmClient 등.
            .system_prompt("You are a search sub-agent.")
            .build()
            .await
    }
}

// parent 의 TaskToolRegistry 에 등록.
let tool = SubAgentTool::<NoCustom>::new(
    "search_sub_agent",
    "Spawn a search sub-agent to handle a search task.",
    Arc::new(SearchFactory),
);
let mut tools = TaskToolRegistry::new();
tools.register(tool).expect("RequiresCleanup tool 등록 OK in TaskToolRegistry");
```

LLM 이 `{"prompt": "search rust async patterns"}` 인자로 도구 호출 → sub-agent
1 run → `SubAgentResult { answer: Option<String>, stop_reason: String,
is_hard_stop: bool }` JSON 으로 parent LLM 에 반환.

### 패턴 2 — 재귀 sub-agent (agent tree)

별 메커니즘 0. **factory 가 자기 IdleTask 의 `TaskToolRegistry` 에 또 다른
`SubAgentTool` 등록** 으로 자연 표현 — 깊이 N 자동.

```rust,no_run
# use std::sync::Arc;
# use async_trait::async_trait;
# use fug_kernel::EmptyLlm;
# use fug_tools::subagent::{SubAgentFactory, SubAgentTool};
# use fug_loop::task::{IdleTask, TaskToolRegistry};
# use fug_types::NoCustom;
struct LeafFactory;
#[async_trait]
impl SubAgentFactory<NoCustom> for LeafFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        IdleTask::<NoCustom>::builder().llm(EmptyLlm).build().await
    }
}

struct MiddleFactory;
#[async_trait]
impl SubAgentFactory<NoCustom> for MiddleFactory {
    async fn build(&self) -> IdleTask<NoCustom> {
        // middle agent 가 leaf 를 호출 가능.
        let leaf_tool = SubAgentTool::<NoCustom>::new(
            "leaf_agent",
            "Leaf-level worker.",
            Arc::new(LeafFactory),
        );
        let mut tools = TaskToolRegistry::new();
        tools.register(leaf_tool).expect("leaf tool register OK");
        IdleTask::<NoCustom>::builder()
            .llm(EmptyLlm)
            .tools(tools)
            .build()
            .await
    }
}
```

무한 재귀 방지 (depth limit / total turn budget / cost cap 등) 는 **Application
책임** — 본 crate scope 외.

### 패턴 3 — parent abort → sub abort 전파

`ToolExecCtx.cancel` 이 sub-agent 까지 자동 전파. parent agent 의 `active.abort()`
호출 → kernel 이 tool 의 `ToolExecCtx.cancel` 발동 → `SubAgentTool::execute` 의
watcher task 가 감지 → sub-agent 의 `cancel_handle()` 통해 abort 발동 → sub
run 이 hard stop 으로 종료.

parent LLM 이 받는 `SubAgentResult` 의 `is_hard_stop = true` + `answer = None` +
`stop_reason` 이 hard stop variant (e.g., `"external_abort"` / `"stream_aborted"` /
`"stream_error"` 중 하나 — kernel 의 mid-stream cancel 처리 디테일 결정).

자세한 회귀 시나리오는 `tests/abort_propagation.rs` 참조.

### stop_reason 어휘

`fug_types::Stop` variant 의 *snake_case stable wire string*:

| Stop variant | stop_reason | is_hard_stop |
|---|---|---|
| `StopAfterTurn` | `"stop_after_turn"` | true |
| `StreamError` | `"stream_error"` | true |
| `StreamAborted` | `"stream_aborted"` | true |
| `ExternalAbort` | `"external_abort"` | true |
| `InvalidResume` | `"invalid_resume"` | true |
| `ResumeIdle` | `"resume_idle"` | true |
| `NoToolCalls` | `"no_tool_calls"` | false |
| `AllToolsTerminate` | `"all_tools_terminate"` | false |
| *그 외 (fug-types 진화 시 추가)* | `"unknown"` | — |

`Stop` 이 `#[non_exhaustive]` 라 외부 crate 의 exhaustive match 컴파일 강제 불가
— 본 crate 안 wildcard fallback (`"unknown"`). fug-types 의 Stop variant 추가는
*fug-types release prep* 단계에서 본 매핑 수동 갱신 자리.

## bash — shell command

`sh -c <command>` 단일 process 자리. `tokio::process::Command` + `kill_on_drop`.

| 속성 | 자리 |
|---|---|
| args | `BashArgs { command: String }` |
| output | `BashOutput { stdout, stderr, exit_code: Option<i32>, signal: Option<i32> }` (Claude Code 정합, FUG-60) — `exit_code=None` + `signal=Some(n)` = signal-terminated |
| cancel_safety | `Unsafe` — kill 후 partial side-effect 가능 |
| truncate | stdout / stderr 각 head 5KB + tail 5KB + marker |
| cancel | `kill_on_drop(true)` — select future drop 시 SIGKILL + reap |

```rust,no_run
use fug_tools::bash::BashTool;
use fug_loop::task::TaskToolRegistry;

let mut tools = TaskToolRegistry::new();
tools.register(BashTool).expect("register");
```

permission gate (명령 allowlist 등) 는 *application 측* (`Behavior::before_tool`
slot) 자리. 본 crate 차원 sandbox / chroot / path traversal 자리 = 없음.

## read — file read

`tokio::fs::File::open` + `seek(offset)` + `take(limit)`.

| 속성 | 자리 |
|---|---|
| args | `ReadArgs { path: PathBuf, offset: Option<u64>, limit: Option<usize> }` |
| output | `ReadOutput { content: String, bytes_read: usize }` |
| cancel_safety | `Safe` — FS read 자체 atomic 아님, 부분 buffer 폐기 자연 OK |
| truncate | content head 25KB + tail 25KB + marker |

`offset` / `limit` 자리 — LLM 이 큰 file 의 *원하는 부분* 직접 요청 (Pi 정합).
둘 다 *byte 자리* (line 자리 변환 자리 application scope).

## write — file write

`tokio::fs::write` overwrite.

| 속성 | 자리 |
|---|---|
| args | `WriteArgs { path: PathBuf, content: String }` |
| output | `WriteOutput { bytes_written: usize }` |
| cancel_safety | `Unsafe` — write 진행 중 abort 시 partial file 가능 |
| overwrite | 항상 overwrite (Pi 정합) |

## edit — file edit

read → single-match check → write. Claude Code 정합 *단일 match 강제*.

| 속성 | 자리 |
|---|---|
| args | `EditArgs { path: PathBuf, old_string: String, new_string: String }` |
| output | `EditOutput { bytes_written: usize }` |
| cancel_safety | `Unsafe` — read → write 합성, write 위험 자연 합류 |
| 0 match | `ToolError::InvalidArgs { msg: "old_string not found in ..." }` |
| 1 match | OK — replace + write |
| 2+ match | `ToolError::InvalidArgs { msg: "expected 1 match, found N ..." }` |

## mcp — Model Context Protocol client

[`mcp`] sub-module 은 외부 MCP server 의 tool 표면을 `fug_kernel::ErasedTool`
adapter 로 변환한다. *Tool* trait 의 compile-time `type Args` / `type Details`
대신 *`ErasedTool` 직접 구현* — MCP tool 의 schema 가 런타임에 결정되기 때문.
kernel `tool.rs` doc comment 의 *"직접 구현은 외부 API 호환 도구 (e.g. MCP)
어댑터에 한정"* 정합 — 본 sub-module 이 최초 실증.

### 진입점

- `McpConfig::{Stdio, Http}` — server 한 개의 connect 설정.
- `McpStdioConfig::new(command).with_arg(...).with_env(key, value)` — child
  process spawn.
- `McpHttpConfig::new(url).with_header(...).with_auth(McpAuth::Bearer { token })`
  — streamable HTTP transport.
- `McpAuth::{Bearer { token }, OAuth2(OAuth2Config)}` — bearer / OAuth2
  client_credentials grant (M7 — `authorization_code` 는 Future Work).
- `McpServer::connect(config) -> Arc<Self>` — transport spawn + rmcp `serve_client`
  + `tools/list` 1회 fetch + adapter 변환.
- `McpServer::tools() -> Vec<Arc<McpTool>>` — fug-kernel `ErasedTool` 어댑터
  목록 (Arc clone — zero-cost).
- `McpServer::shutdown(self: Arc<Self>)` — graceful cancel. `Arc::try_unwrap`
  실패 (shared) 는 `McpError::Connect` 반환.

### transport

| Variant | rmcp feature | 설명 |
|---|---|---|
| `Stdio` | `transport-child-process` | `TokioChildProcess` — `kill_on_drop` 자동 |
| `Http` | `transport-streamable-http-client-reqwest` | streamable HTTP. SSE 는 streamable HTTP 안에 transitively (`client-side-sse`) 흡수 — rmcp 1.7 의 SSE-only client transport 부재 |

### 사용 예 — stdio

```rust,no_run
use fug_tools::mcp::{McpConfig, McpServer, McpStdioConfig};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let config = McpConfig::Stdio(
    McpStdioConfig::new("node").with_arg("mcp-server.js"),
);
let server = McpServer::connect(config).await?;

for tool in server.tools() {
    println!("MCP tool: {}", tool.name());
    // application 측 registry 합류는 FUG-65 (별 task).
}
# Ok(())
# }
```

### 사용 예 — HTTP + bearer

```rust,no_run
use fug_tools::mcp::{McpAuth, McpConfig, McpHttpConfig, McpServer};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let config = McpConfig::Http(
    McpHttpConfig::new("https://mcp.example.com/mcp")
        .with_auth(McpAuth::Bearer {
            token: std::env::var("MCP_TOKEN")?,
        }),
);
let server = McpServer::connect(config).await?;
# Ok(())
# }
```

### 책임 분배

- **본 sub-module** = adapter 만 (MCP protocol 어댑팅 + server lifecycle +
  config 데이터 구조). `Arc<McpTool>` 목록을 외부에 노출.
- **registry 합류 (`ChatToolRegistry` 등록)** = FUG-65 (별 task). chat-cli /
  task-cli 의 `.mcp.json` 자동 로드.
- **permission gate** = application 측 `ChatBehavior::before_tool` slot.
- **token cache / refresh** = M1 안 *connect 시점 1회 fetch* 만. 만료 자동
  refresh 는 Future Work. rmcp 자체의 `reinit_on_expired_session` 이 호출자
  측 회복을 일부 흡수.
- **HTTPS 강제** = 본 sub-module 차원에서는 없음. URL 자유 (http:// 허용 —
  local dev). production 에서는 HTTPS 권장 — bearer token / OAuth secret 의
  log redact 는 application 책임.

### 의존

- `rmcp 1.7` — modelcontextprotocol 공식 Rust SDK.
- `oauth2 5` — `client_credentials` grant 진입점.
- `reqwest` (workspace dep) — oauth2 의 async HTTP client.

자세한 결정 흐름: [`docs/history/fug-62-mcp-wrapper.md`](../../docs/history/fug-62-mcp-wrapper.md).

## Future Work

본 crate 의 *발견 후 진입* 자리 (B 패턴 — *사용 비용 발견 후* 별 chore task 등록).

| 자리 | 우선순위 | 설명 |
|---|---|---|
| bash full process tree kill | mid | `nix` crate + `setpgid` — fork 자식 process 자리도 함께 kill |
| bash compound command parsing | low | `&&` / `\|\|` / `;` literal pipe 자리 — 현재 `sh -c` 위임 |
| bash cwd / env explicit args | mid | 현재 cwd 만 (`std::env::current_dir`). explicit args = sandbox 자리 |
| bash output truncate 적응 정책 | high | skill 별 한계 / spill to file / 적응 자리 (application scope, L9 후속) |
| read live streaming / lazy chunk | low | 1MB+ file 의 *원하는 부분 lazy load* — 현재 offset/limit 자리 합리 default |
| read 자리 line 자리 변환 | mid | LLM 의 *line 자리 요청* → byte offset 자리 변환 (application 또는 helper) |
| write no-overwrite 옵션 | mid | `WriteArgs.overwrite: bool` field 추가 — `O_EXCL` 자리 (M6) |
| write atomic 자리 | mid | tempfile + rename (concurrent write 자리 race 회피) |
| edit regex / all-match replace | low | `EditArgs.mode: Literal \| Regex \| All` field 추가 (M7) |
| Windows / cross-platform | low | 현 Unix 가정 (`sh -c`). PowerShell / cmd 자리 (M12) |
| ~~MCP server wrapper~~ | ✅ | ~~`mcp` crate 자리 — MCP server lifecycle + tool 변환 (L7, FUG-62)~~ — **완료 (FUG-62)**. 후속: `tools/list_changed` 동적 갱신 / `resources` / `prompts` 표면 / chain MCP / OAuth2 `authorization_code` grant / per-server `cancel_safety` override / token refresh 자동 / `_meta` 필드 전달 등 → 별 task |
| chat-cli / task-cli default 등록 (MCP `.mcp.json` 자동 로드 포함) | high | default tool set 자리 + MCP config 파일 자동 로드 + ChatToolRegistry 등록 — application scope (L6, FUG-65) |
| FUG-54 skill 통합 | mid | skill 별 다른 tool subset 노출 자리 (L8, FUG-63) |
| subagent::default_schema 의 schemars 정정 | low | 기존 hand-rolled JSON Schema → `schemars` derive 통합 (M4 후속) |
| permission UX (Behavior::before_tool default impl) | mid | application 정책 위임 자리 (L4 후속, FUG-63) |
| fug-kernel `ToolError::Execution { msg }` 자리 → `ToolError::execution()` helper 합류 | mid | fug-types `ToolError::execution()` helper (FUG-60) — fug-kernel 안 20+ 자리 정정 자리 별 chore |
| `ToolError::invalid_args(msg)` helper 추가 | low | `ToolError::execution()` 자리 정합. edit.rs 2 자리 + fug-kernel 자리 3+ 자리 dedup (simplify reuse follow-up 자리) |
| 4 tool `LazyLock<ToolSchema>` boilerplate dedup | low | `define_tool_schema!` macro 자리 (FUG-60 K7 — `schema_for!` macro 자리 generic 함수 자연 불가 라 macro 자리 자연) |
| `BashOutput.exit_code: Option<i32>` 자리 진화 patterns 명시 | low | Pi / Codex / Claude Code 자리 reference 자리 wire 자리 진화 자리 (FUG-60 K8 — `Option<i32>` + `signal` Claude Code 정합 진입 완료) |

## 참고

- ground-truth § 1: fork = sub-agent (도구로 표현, kernel API 아님)
- ground-truth § 3: 얕은 책임, 깊은 보장 (본 crate = Tool impl 만)
- tech-spec § 5.8 § 6 milestones
- 기획 문서:
  - subagent: `docs/history/theta-2b-subagent-tool.md`
  - bash/read/write/edit + rename: `docs/history/fug-59-fug-tools.md`
  - mcp wrapper: `docs/history/fug-62-mcp-wrapper.md`
- 통합 회귀: `tests/{happy_path,recursion_depth_2,abort_propagation,registry_integration}.rs`
- unit 회귀: 각 sub-module 의 `#[cfg(test)] mod tests`
