# fug — Tech Spec

## 1. 요약 (Summary)

`fug`는 자율 에이전트의 메시지 처리 + 도구 실행 + 외부 통신을 *작고 견고하게* 처리하는 Rust 라이브러리. earendil-works/pi의 `pi-agent-core` (TypeScript)를 1:1 포팅하지 않고, 그 *핵심 문제*를 추출해 Rust 타입 시스템으로 컴파일 타임 강제한다. kernel + loop 분리로 단일 코어 + 여러 use case (chat, task) 지원.

## 2. 배경 (Background)

자율 에이전트는 LLM 호출 + 도구 실행 + 사용자 상호작용을 인터리빙하는 비동기 시스템. pi-agent-core가 이를 잘 풀었지만 TypeScript의 한계와 단일 클래스 디자인으로 다음 4가지 내재 문제를 가진다:

1. **이중 transcript** — 루프 스크래치 + Agent 상태가 따로 mutate. 정합성 책임이 이벤트 흐름에 위탁됨.
2. **Listener barrier hack** — 동일 `subscribe(callback)` 메커니즘이 *관찰자*와 *결정점*을 둘 다 처리. backpressure가 모든 구독자에 일률 적용.
3. **`continue()` 오버로드** — 한 메서드에 3가지 의미 (resume / steering drain / follow-up drain)가 conflated.
4. **에러 fake 합성** — 외부 throw를 catch해 가짜 이벤트 시퀀스 합성. 봉합 로직.

Rust로 재정의하면서 invariant를 *컴파일 타임에 강제*하고, 외부 I/O를 *port로 격리*해 floor 1이 자체적으로 병목 안 만들게 한다.

## 3. 목표 (Goals)

- **9 invariant 강제**. 5개는 컴파일 타임, 나머지는 런타임 + adapter 책임.
- **종료 7 enum case 외엔 안 멈춤** (Hard 5 + Soft 2). exhaustive match로 분기 강제.
- **모든 외부 호출에 시간 상한**. port 추상화 + deadline + cancel grace로 floor 1 자체 hang 0.
- **단일 actor task 안 race 0**. actor 모델로 자연 보장.
- **crate 경계로 *작음* 강제**. kernel crate에 loop/adapter/utility 코드 못 섞임.
- **chat / task 두 loop 우선 구현**. Replay/Eval/Server/Pair 등은 향후.

## 4. 목표가 아닌 것 (Non-Goals)

floor 1이 *하지 않는* 것:

- 디스크/네트워크 직접 접근 (port 통해서만)
- retry / circuit breaker (floor 3 — 자원/회복)
- compaction / GC (floor 3)
- 사용자 상호작용 / UI / app orchestration (**Application layer** — loop 위. UI 는 Application 의 한 부분)
- 다중 agent 조율 (외부 Application — 예: seogi 가 task-loop 를 사용하는 application)
- 결과 검증 / 출력 포맷 강제 (floor 4 — 도메인 검증)
- LLM 비용 트래킹 / 메트릭 (floor 5 — 운영)
- LLM provider별 디테일 (adapter 내부)
- 분기 탐색 / sub-agent 조율 (도구 + 외부 supervisor)

## 5. 계획 (Plan)

floor 1은 **kernel + loop** 분리. kernel이 invariant 강제 + 외부 의존을 port로 격리. loop가 use case별 정책 결정.

### 5.1 5층 레이어 모델

```
[ Floor 5: 운영 (배포, 비용) ]                 ← 외부
[ Floor 4: 도메인 검증 (출력 포맷, 평가) ]      ← 외부
[ Floor 3: 자원/회복 (compaction, retry) ]    ← 외부
[ Floor 2: 관찰성 (trace, metric) ]           ← 외부
[ Floor 1: kernel + loop ]                  ← fug
[ Floor 0: 도구 구현, LLM client ]            ← port 뒤
```

### 5.2 9 Invariant

| # | 이름 | 책임 | 강제 시점 |
|---|---|---|---|
| I1 | single-flight | loop | 컴파일 (typestate) |
| I2 | commit-by-event | kernel | 컴파일 (typestate) |
| ~~I3~~ | ~~two-phase shutdown~~ | loop | 런타임 (explicit shutdown) |
| I4 | batch ordering | kernel | 정책 (stage 경계) |
| I5 | turn-boundary injection | loop | 정책 |
| I6 | errors-as-data | kernel | 컴파일+런타임 (Result/enum) |
| I7 | closed termination | kernel | 컴파일 (exhaustive) |
| I8 | LLM boundary | kernel | 컴파일 (private constructor) |
| I9 | validated execution | kernel | 컴파일 (typestate chain) |
| + | cancel safety | kernel + tool | 런타임 (Tool 메타데이터 + register 검증) |

자세히 → [concept/01-invariants.md](concept/01-invariants.md)

### 5.3 아키텍처

```
   Application layer (외부 — Claude Code / seogi / IDE plugin / CI bot / ...)
   1+ loop 사용 (단일 또는 조합). UI 는 Application 의 한 부분.
   fug 제공 reference (선택): fug (chat / task / login subcommand)
                        │
                        ▼  uses
[ Chat Loop ] ───┐                ┌─── [ Task Loop ]
                 ├──[ Kernel ]────┤
                 └────────┬───────┘
                          │ port traits
              ┌───────────┴───────────┐
              │ LlmClient · Tool ·    │
              │ KernelHooks · Clock   │
              └───────────────────────┘
                  ↑ adapter 구현
```

자세히 → [concept/02-architecture.md](concept/02-architecture.md)

### 5.4 외부 I/O — 6 채널

| 채널 | 타입 | 보장 |
|---|---|---|
| commands | mpsc(64) | lossless |
| events | broadcast(256) | **lossy** |
| commits | mpsc(128) | lossless |
| outcomes | mpsc(8) | lossless |
| abort | CancellationToken | 비차단 |
| hooks | trait callback | 동기 |

자세히 → [concept/03-channels.md](concept/03-channels.md)

### 5.5 내부 stage

ROP (Railway-Oriented Programming) 패러다임. 18 stage을 3 레벨로 분해.

- Level A Run (4): setup / run_turn_loop / drain_follow_up / finalize
- Level B Turn (9): inject_pending → ... → pull_steering
- Level C Tool (6): resolve → validate → before_hook → execute → after_hook → finalize

자세히 → [concept/04-stages.md](concept/04-stages.md)

### 5.6 타입 모델

`Stop` 평탄 enum + `is_hard()` exhaustive match. `StageItem = Event | Commit | Stop` 평탄 3-variant enum. `StageResult = Result<(), Stop>` ROP 합성. `StageCtx<'a, C>` 8 필드 (events/commits sender 포함). typestate chain 4개 (cancel safety는 runtime check). Stage 시그니처는 *layer별 분리* (Run-Stage = orchestration async fn, Turn-Stage = stream-yielding, Tool-Stage = plain helper).

ζ-5a 박힘: Validation chain 의 transition 메서드 (`validate` / `check_permission` / `execute`) 가 self-소비 형태로 구현. fug-kernel pipeline 은 `ValidatedCall<Value>` / `PermittedCall<Value>` *단일 instantiation* (erased 경로). `ProcessToolCtx<'a, C>` 가 `StageCtx` 와 동일 reference-bundle 패턴으로 toolCall 마다 재사용.

ζ-5b 박힘: `RunState` 8 필드로 확장 — `finalized_results: Vec<FinalizedResult>` (B5 → B6 hand-off slot) + `turn_idx: u32` (B7 TurnEnd event 시드, 증가는 A2 책임) + `current_tool_calls: Vec<(UnvalidatedCall, ToolCallId)>` (I4 ordering 채널 식별자 보존). `KernelConfig` 가 `default_tool_execution: ToolExecutionMode` 필드 추가 (`Sequential | Parallel` enum). `stage::turn` 모듈 path 단축 — 각 stage 파일 `mod` private + `pub use`, 외부 호출 `turn::inject_pending(state, ctx)` 단일 이름 (Rust type/value namespace 분리 활용). `ProcessToolCtx::From<&StageCtx>` impl 도입 — B5 의 toolCall 마다 한 줄로 조립.

ζ-5d 박힘: `state.{steering_queue, follow_up_queue}` 가 `Mailbox<C> = Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>` 로 진화. KernelActor + B9/A3 의 single-producer/single-consumer mailbox.

자세히 → [concept/05-types.md](concept/05-types.md)

### 5.7 방어적 디자인

10 추가 (abort 분리 / Shutdown 두 종 / hook deadline 등) + 6 bottleneck 처리 + latency-transparent 계약.

자세히 → [concept/06-defensive-design.md](concept/06-defensive-design.md)

### 5.8 crate 구조

```
fug/                              (workspace root)
├── Cargo.toml
└── crates/
    │
    │  Floor 1 (fug 자체) :
    ├── fug-types/                순수 타입 (의존 0)              [ζ-1]
    ├── fug-kernel/               floor 1 actor + stages + ports  [ζ-1]
    │
    │  Loop layer :
    ├── fug-loop/                 chat + task use case library    [η-1 / θ-2a]
    │   ├── src/chat/            chat sub-module (multi-turn)    [η-1 진입]
    │   └── src/task/            task sub-module (1-shot)        [θ-1 진입]
    │
    │  Adapter layer (port impl, per-trait crate + provider sub-module) :
    ├── fug-llm/                  LlmClient impl 통합 (anthropic/  [η-2a]
    │                             sub-module, 향후 openai/ 형제)
    ├── fug-jsonl-persister/      persistence backend (--resume)  [η-2c]
    ├── fug-tools/                builtin Tool 모음               [θ-2b / FUG-59]
    │                             (subagent / bash / read / write / edit
    │                             / mcp sub-module — FUG-62)
    │  (기타 adapter crate 는 사용자 작성 / 향후 ship)
    │
    │  Application layer (reference, optional) :
    └── fug/                      통합 binary — chat/task/login    [FUG-143]
                                  app/{shared,chat,task} + fug.toml (FUG-144).
                                  app/shared 가 흡수: mcp register helper
                                  (FUG-69 → FUG-142) + LLM client 구성
                                  (FUG-141 → FUG-146)
```

각 crate는 해당 phase의 *첫 task*에서 생성. ζ-1에선 fug-types, fug-kernel만 skeleton. loop/adapter/application은 그 phase 진입 시 추가 — *YAGNI*, 미리 만들지 않음.

> *공유 utility crate* (구 `fug-harness`) 자리는 폐기됨 (FUG-38). 4 후보 helper (boundary task / jsonl persister / hook deadline / compaction) 의 자연 자리가 kernel / 첫 호출자 adapter / Floor 3 외부 로 *이미 존재* — 별 dumping ground 부재. 자세히는 `concept/00-glossary.md` *loop* entry 의 "공유 패턴의 자리" 단락 + `concept/07-pi-mapping.md § 6`.

**Layer 별 책임 (자세히는 `concept/02-architecture.md` + `concept/00-glossary.md` 참조)**:
- **Loop** — use case 별 *얇은 정책 wrapper* (KernelHooks impl + Adapter selection + Handle routing). 3 본질 책임.
- **Adapter** — kernel port trait 의 *외부 자원* 구현 (OS device driver 정확 대응). LLM / Tool / Clock / Persistence impl. **per-trait crate** 정책 (FUG-28) — *같은 trait 구현은 같은 crate 의 형제 sub-module*, 다른 trait 은 별 crate. provider 별 분리는 feature flag (예: `fug-llm` 의 `[features] anthropic, openai`). 사용자가 여러 provider 를 고를 때 의존 entry 1개로 충분, 개발자가 N provider release/CI 매트릭스 부담 0.
- **Application** — loop 사용하는 *프로그램* (UI 포함, 그러나 UI 가 전부 아님). 1+ loop 조합 가능. fug 가 제공하는 reference apps 외 *실 사용자 application (Claude Code / seogi / IDE plugin 등)* 은 외부.

> 향후 추가 loop (Replay / Eval / Server / Pair / Scheduled / Webhook / Embedded 등 — 9 use case 검증된 후보. 자세히는 [concept/02-architecture.md](concept/02-architecture.md) *다른 loop 후보* 표 + [concept/00-glossary.md](concept/00-glossary.md) `loop` entry 의 분류 (basic/meta/composition/wrapper) 참조) 는 *별 phase 미할당*. 실 작업 진입 시점에 결정.

### 5.8.1 프로젝트 표준 (workspace 전체 적용)

모든 crate가 공유하는 *프로젝트 표준*. `[workspace.package]`로 정의해 일관 유지.

| 항목 | 값 | 근거 |
|---|---|---|
| `edition` | `"2024"` | 최신 stable edition |
| `rust-version` | `"1.85"` | edition 2024 요구 |
| `license` | `"MIT OR Apache-2.0"` | Rust 생태계 표준 dual license |
| `repository` | `"https://github.com/joowankim/fug"` | 공식 origin |
| `authors` | (현재 owner) | |

**Cargo.lock 추적**: git에 추적함. 라이브러리 워크스페이스라 publish 시점엔 무시되지만, 워크스페이스 내 *reproducible build* 위해 commit.

**`[workspace.dependencies]`**: ζ-1에선 빈 상태로 시작. 각 task에서 *필요한 것만* 추가.

### 5.9 pi-agent-core 매핑

direct(20+) / decomposed(4) / bundled(3) / eliminated(7) / newly added(11) / out of scope(7) 6 카테고리.

자세히 → [concept/07-pi-mapping.md](concept/07-pi-mapping.md)

## 6. 마일스톤 (Milestones)

| 단계 | 산출물 | 핵심 결정 |
|---|---|---|
| **ζ-1** | workspace skeleton (fug-types, fug-kernel — 빈 lib.rs, cargo build 통과) | edition/MSRV/license, workspace.package 공통 메타데이터 |
| **ζ-2** | fug-types 핵심 타입 (Stop, Partial/Committed, AgentMessage, AgentEvent, MessageRef Arc, CancelSafety, ToolResult, ToolError, ToolSchema, LlmRequest, LlmMessage, ThinkingLevel 등) | typestate 디테일, `#[non_exhaustive]` 정책 |
| **ζ-3** | fug-kernel skeleton (KernelHandle/ReadyHandle/ActiveHandle, KernelCommand, ConfigPatch, StageCtx, StageItem 3-variant, StageResult alias, Tool trait + ErasedTool + ToolAdapter + ToolRegistry base, KernelHooks single trait, HookCtx, ExecCtx, Clock now()-only, LlmClient port) | port 시그니처, `tokio::time` 직접 사용 |
| **ζ-4** | 인프라 + Turn-Stage prototype: `stream_assistant` 구현 + Mock LlmClient adapter + `BoxStream`/`async_stream` 표준 패턴 문서 + `drive_stage` helper | async_stream lifetime 패턴 검증, stream! 안 cancel 체크 패턴 |
| **ζ-5a** | Tool-Stage 6개 (C1~C6) + `process_tool_call` + `ProcessToolCtx` reference bundle + `KernelConfig.tool_deadline` + `EchoTool`/`MockTool<A,D>` + `ErasedTool::validate_args` | typestate chain `<Value>` 단일 instantiation, C4 cancel grace enforcement, Tool::Args 에 `Serialize` bound 추가 |
| **ζ-5b** | Turn-Stage 나머지 8개 (B1, B2, B4~B9) + `run_turn` ROP 합성 | stage 합성 패턴 finalize |
| **ζ-5c** | Run-Stage 4개 (A1, A2, A4) + A3 inline 분기 + `run_a_pipeline` + KernelActor `tokio::select!` main loop | main loop 패턴 — **완료 (PR #20)** |
| **ζ-5d** | mid-run injection mailbox — `state.{steering_queue, follow_up_queue}` 가 `Mailbox<C>` (`Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>`) 로 진화, KernelActor mid-run dispatch (lock+push) / B9·A3 (lock+drain) | 진정 mid-run injection 지원 — **완료 (PR #21)** |
| **ζ-6** | 통합 테스트 시나리오 (~17개) + Mock adapter 정비 (LlmClient/Clock/Tool/Hooks) + invariant 커버리지 체크리스트 | 테스트 fixture 표준 |
| **η-1** | fug-loop::chat skeleton (D2 functional — IdleChat/ActiveChat typestate, ChatHooks 5 impl, ChatToolRegistry, ChatEvent, routing dispatch, Mock LLM 통합 테스트) | 실 type 명 `IdleChat` / `ActiveChat` 채택 (η-1 진입 시 결정 — 잠정 `ChatMode` placeholder 폐기) |
| **η-2a** | `fug-llm` — LlmClient impl 통합 crate (anthropic/ sub-module 우선, streaming + thinking + tool use) | per-trait crate + provider sub-module 정책 standard |
| **η-2b** | chat-loop 기능 확장 — `ChatBehavior<C>` sub-trait (custom hook override 슬롯, 4 default method = `KernelHooks` 4 default mirror, `convert_to_llm` chat-policy 고정) + `.max_turns(u32)` builder option. sub-loop (discussion / execution) 분기는 진입 시 *deferred* (FUG-30 결과 — invariant 정책 차이 0 확인, η-2c compaction/--resume 진입 후 재검토). 자세: `docs/history/eta-2b-chat-mode-extensions.md` | ChatBehavior 슬롯 + max_turns |
| **η-2c** | `--resume` 메커니즘 — `Persister<C>` port (fug-kernel) + `fug-jsonl-persister` adapter crate + chat-loop wiring (5-param typestate builder, routing task save, `CompactingBehavior` minimal demo, `PersistErrorHandler` trait, `IdleChat::load_session_for_resume` static helper) | **완료 (FUG-31)** — session 영속화 + ChatBehavior::transform_context 슬롯 활용 데모. *후속 (θ-2a, FUG-34): `PersistErrorHandler` / `CommitSaver` / `PersisterCommitSaver` / `CaptureHandler` 가 fug-kernel 으로 흡수 — 두 번째 호출자 (task-loop) 등장 trigger. chat-loop 외부 표면 re-export 보존.* |
| **η-2d** | slash command pattern — `QuitBehavior` + `QuitHandle` (should_stop 슬롯 reference impl) + `crates/fug-loop/README.md` (5 표준 명령 → API mapping + Application dispatch pseudo-code + *fug 가 제공하지 않는 것*) + sub-loop 폐기 finalize. SlashCommand trait / parser / dispatcher 부재 (Application 책임 명시). 자세: `docs/history/eta-2d-slash-command.md` | **완료 (FUG-32)** — η-2c 의 transform_context 슬롯 데모 패턴을 should_stop 슬롯에 1회 더 적용 + Application ↔ loop 인터페이스 영구화 |
| **η-app** | `fug-chat-cli` — Claude Code-like TUI reference application. ratatui + crossterm TUI + clap CLI + 실 Anthropic adapter (η-2a) + `JsonlPersister` `--resume` (η-2c) + 5 표준 slash command (η-2d) + `PermissionPromptBehavior` (η-2b `before_tool` slot 첫 호출자, FUG-67 진화 — `PermissionPolicy::AllowAll \| Configured` enum + skill `permissions:` 분기 + `--yolo` flag + bash / write / mcp config category) + `AppBehavior` 합성 (Quit + SkillPolicy + Permission + Compacting + **SkillOutputLimits — FUG-64 진화, `after_tool` slot 의 skill turn cap + spill to file**) + ChatToolRegistry 4 tool default. 자세: `docs/history/eta-app-chat-cli.md` | **완료 (FUG-33)** |
| **θ-1** | fug-loop::task skeleton (IdleTask/ActiveTask, TaskHooks, TaskToolRegistry, TaskEvent, Extractor) — chat 패턴 재사용 | 실 type 명 `IdleTask` / `ActiveTask` 채택 (θ-1 진입 시 결정 — 잠정 `TaskMode` placeholder 폐기) |
| **θ-2a** | task real LLM + persistence — `IdleTaskBuilder<C, L, K, P>` typestate 4-param 진화 + `build_with_persister()` + routing `PersistenceHandlers` struct + *drain-before-outcome* mechanism (heavy cleanup 강제) + `CommitSaver` / `PersistErrorHandler` / `CaptureHandler` fug-kernel 추출 + `live_anthropic` cgg-gate + tests (persistence_save / abort / cleanup_tool / persist_error_handler / anthropic_live). 자세: `docs/history/theta-2a-real-llm-persistence.md` | **완료 (FUG-34)** — task supervisor 통합 인터페이스 + heavy cleanup 정책 영구화 |
| **θ-2b** | `fug-tools::subagent` (FUG-59 rename 후 sub-module, 구 `fug-subagent-tool` crate) — sub-agent spawn tool. `SubAgentTool<C>` (Tool impl, `cancel_safety::RequiresCleanup`) + `SubAgentFactory<C>` (async trait, 매 호출 fresh `IdleTask<C>`) + `SubAgentArgs` / `SubAgentResult` (LLM wire) + `default_schema` helper + `fug-loop::task::ActiveTask::cancel_handle()` additive (parent cancel → sub abort 전파 통로). 자세: `docs/history/theta-2b-subagent-tool.md` | **완료 (FUG-35)** — ground-truth § 1 "fork = sub-agent (도구 표현, kernel API 아님)" 의 최초 실증. `Stop` `#[non_exhaustive]` 외부 wildcard fallback (`"unknown"`) + 7-variant 회귀 테스트 자리. ChatToolRegistry 등록 거부 = *알려진 제약* (Tool trait 레벨 loop-agnostic, policy 레벨 chat-loop 거부) — *FUG-55 폐기*. |
| **θ-app** | `fug-task-cli` (선택) — 1-shot headless task CLI reference application. 3 phase 분리 (prepare / execute / finalize, Impureim Sandwich) + 11 CLI 옵션 + stdout/stderr/exit code 분리 (Unix 도구 모델) + ~~`ModelInjectingLlm` production wrapper (kernel B2 빈 model 우회 — *task-cli scope local fix*, 공통 fix 는 별 chore 자리)~~ → *공통 fix 완료 (FUG-46) — `KernelConfig.{model, max_tokens}` 진입 자리로 흡수, `ModelInjectingLlm` wrapper 제거* + `--max-duration` Application watcher task (`TaskBehavior` trait 미도입 결정 보존) + 0-tool default + SubAgentTool README 가이드. 자세: `docs/history/theta-app-task-cli.md` | **완료 (FUG-36)** — fug-chat-cli (η-app) 의 interactive TUI 자리에 대응하는 1-shot headless 진입점 (cron / CI bot / supervisor / batch script). |

각 단계는 직전 단계 인터페이스 안정화 후 진입. 각 ζ-N은 seogi 워크플로의 atomic 작업.

> 머지된 chore: **FUG-21 (PR #22)** — `actor_integration.rs` 786 줄을 시나리오 그룹별 (idle / mid-run / lifecycle) 파일 분할.
>
> 머지된 chore: **FUG-46 (PR #47)** — kernel B2 빈 model 공통 fix. `KernelConfig.{model, max_tokens}` field 추가 + 3 wrapper 자리 (θ-2a test-local / θ-app production / task-loop test-local) KernelConfig 합류. *driver / Application 명시 책임*.
>
> 머지된 chore: **FUG-48 (PR #49)** — loop builder `.model()` / `.max_tokens()` 편의 chain. chat-loop + task-loop 둘 다 setter 추가 + 3 호출자 (chat-cli `build_idle` / task-cli `build_idle_task` / task-loop `anthropic_live` test) 의 2-line cfg mutation 패턴을 1-line chain 으로 정리.
>
> 머지된 chore: **FUG-50 (PR #51)** — chat-cli `cli.model` 2-clone → 1-clone (partial move 패턴) + workspace 기존 clippy `len_zero` 위반 (`fug-loop/tests/task/persist_error_handler.rs:66`) 해소. `cargo clippy --workspace -- -D warnings` GREEN 자리.
>
> 머지된 chore: **FUG-51 (PR #52)** — `--max-tokens` CLI flag + config field (chat-cli + task-cli). `DEFAULT_MAX_TOKENS = 4096` + `pick_max_tokens` helper (FUG-36 `pick_model` 패턴 정합) + `.max_tokens()` chain 진입. **FUG-46 식별 자리 4건 (FUG-46 / FUG-48 / FUG-50 / FUG-51) 모두 완료**.
>
> 머지된 bug fix: **FUG-83 (PR #85)** — kernel B2 `prepare_llm_context` 가 `LlmRequest.tools` / `LlmRequest.thinking` 을 set 하지 않아 모든 provider 의 tool 호출 영구 차단 결함 fix. `ToolRegistry::schemas()` helper 추가 + `KernelConfig.thinking: ThinkingLevel` field 추가 (Off default) + B2 합성 두 라인 (`req.tools = ctx.tools.schemas()` / `req.thinking = ctx.config.thinking`). FUG-46 의 *driver / Application 명시 책임* 패턴 정합.
>
> 머지된 bug fix: **FUG-85 (PR #86)** — Gemini adapter 의 `build_wire_tools` 가 schemars 자동 출력 (`$schema` 메타데이터 + `Option<T>` 의 `"type": ["X", "null"]` nullable 형식) 을 정정 없이 wire 합성 → Gemini API 가 HTTP 400 INVALID_ARGUMENT 거부 → 응답 0 자. FUG-83 머지 후 *처음으로* tool schema 가 wire 에 흘러가면서 표면화. `sanitize_schema` 함수 추가 (재귀 `$schema` 제거 + nullable type array → `nullable: true` 변환). FUG-77 시나리오 3~10 차단 자리 해소.
>
> 머지된 feature: **FUG-86 (PR #87)** — chat-cli TUI 에 LLM 호출 실패 알림 표시. FUG-85 진단에서 사용자가 지적한 *응답 0 자 증상* UX 결함 해소. `ChatEvent::RunEnded { stop }` variant 추가 + `RenderedMessage::Notice { kind, text }` + `NoticeKind { Error, Warning }` 도입. `Stop::StreamError` / `StreamAborted` → 빨강 알림, `StopAfterTurn` → 노랑 알림, 정상 종료 (`NoToolCalls` / `AllToolsTerminate` / `ExternalAbort`) → 알림 부재. 미래 LLM 호출 실패 자리가 *조용히 dropped* 되지 않게 방어성 자리 도입.
>
> 머지된 feature: **FUG-84 (PR #?)** — chat-cli built-in default system prompt 도입. `merged_system_prompt` fallback chain 자리 *cli > config > None* → *cli > config > BUILTIN_SYSTEM_PROMPT* 확장. 영어 default (토큰 효율성 — system prompt 매 turn 누적) + `"Respond in the same language as the user's message."` 명시로 응답 언어 LLM 자연 동작 위임. tool capability 자체는 wire 의 `tools` 필드 (FUG-83) 가 일차이므로 prompt 에 도구 목록 합성 부재. task-cli 자리는 *headless 사용자 명시 책임* 자연이라 범위 밖.

> **ι phase 폐기** (FUG-38) — 구 ι-1 (`fug-harness`) / ι-2~ (jsonl persister advanced / compaction helper / boundary task helper) milestone 은 *자산 0 확인 후* phase 자체 제거. 후속 helper 가 발견 시점에 자기 자리 (kernel / 첫 호출자 adapter / Floor 3 외부) 로 흡수. micro-crate 추출 필요 시 *그 시점에 자기 task* 로 진입.

> **Loop layer 4-step rename + crate 통합** (FUG-53) — *driver* (FUG-22까지) → *distro* (FUG-23) → *mode* (FUG-24 ~ FUG-52) → **`loop`** (FUG-53 이후). Application layer 도입 (FUG-25) 후 *mode* 의 *mutually exclusive 상태* 함의가 *동시 운용 현실* 과 mismatch 발견 — `loop` 가 *lifecycle 본질 (multi-turn vs 1-shot)* 직접 표현. 동반 변경: `fug-chat-mode` + `fug-task-mode` 두 crate 를 `fug-loop` 단일 crate (chat / task sub-module) 로 통합 (얇은 통합, 9 → 8 crate). 자세: `docs/concept/00-glossary.md` 의 *loop* / *naming note* entry + `docs/history/fug-53-loop-integration.md`.

## 7. 이외 고려 사항 (Other Considerations)

논의됐지만 채택되지 않은 디자인:

- **단일 stream output**: ROP 순도는 더 높지만 lossless를 loop 책임으로 미룸. multi-channel API로 결정 — kernel API에 lossless 보장을 박음.
- **Two-phase shutdown**: pi의 `agent_end` 후 listener await 패턴. Rust엔 AsyncDrop 없음 + listener 책임 명확화 위해 explicit shutdown + listener-owned join으로 대체.
- **Agent 인스턴스 분기/되감기 primitive**: kernel API에 박는 안 검토 후 거부. agent의 sub-agent spawn *도구*로 표현 (Unix fork 모델). *실증 — `fug-tools::subagent` (θ-2b, FUG-35; FUG-59 rename 후 sub-module) — `Tool` trait 만으로 sub-agent spawn 가능함을 검증. kernel API 추가 0.*
- **다중 agent supervisor**: kernel이 다중 agent 관리하는 안 거부. 외부 supervisor (seogi 등)에 위임. kernel은 single-flight per agent.
- **runtime-agnostic kernel**: tokio 비종속 디자인 검토 후 거부. *이른 추상화*. tokio 채택, port (Clock 등)만 추상화로 추후 적응 여지.
- **Listener registration order의 barrier 의미**: pi의 패턴. observer/hook 분리로 대체.
- **declaration merging 스타일 custom 메시지**: TS 패턴. generic `C: CustomMsg`로 대체.

자세한 미해결/이월 → [concept/08-deferred.md](concept/08-deferred.md)
