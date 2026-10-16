# Architecture (아키텍처)

> kernel + loop 분리. port/adapter 패턴으로 외부 의존 격리.

## 개념 (Concept)

### 큰 그림

```
┌──────────────────────────────────────────────┐
│  Application layer (외부)                     │
│                                              │
│  Claude Code / seogi / IDE plugin /           │
│  CI bot / batch script / 사용자 자작 ...      │
│                                              │
│  1+ loop 사용 (단일 또는 조합).               │
│  UI 는 Application 의 한 부분.                │
│                                              │
│  fug 제공 reference (선택):                   │
│  fug (chat / task / login)                    │
└──────────────────────┬───────────────────────┘
                       │ uses
              ┌────────┴─────────┐
              ▼                  ▼
┌──────────────────┐        ┌──────────────────┐
│    Chat Loop     │        │    Task Loop     │
│ (chat use case)  │        │ (task use case)  │
│                  │        │                  │
│ - turn-boundary  │        │ - external       │
│ - light cleanup  │        │   supervisor     │
│ - --resume       │        │   (seogi 등)     │
│ - max_turns cap  │        │ - heavy persist  │
│ - ChatBehavior   │        │ - preemption     │
│   slot           │        │ - sub-agent tool │
│ - sub-modes:     │        │                  │
│   dropped        │        │                  │
└────────┬─────────┘        └─────────┬────────┘
         │                            │
         └──────────────┬─────────────┘
                        │
          ┌─────────────▼──────────────┐
          │      AgentKernel           │
          │  (single actor task)       │
          │  - invariant 강제          │
          │  - stage pipeline (ROP)    │
          │  - I/O via port            │
          └─────────────┬──────────────┘
                        │
                        │ port traits
          ┌─────────────▼──────────────┐
          │  LlmClient · Tool ·        │
          │  KernelHooks · Clock       │
          └─────────────┬──────────────┘
                        │
                        │ implementations
          ┌─────────────▼──────────────┐
          │     Adapters               │
          │  - AnthropicAdapter        │
          │  - OpenAiAdapter           │
          │  - MockLlm (test)          │
          │  - CustomTool (user-defined)│
          │  - RealClock / MockClock   │
          └────────────────────────────┘
```

### kernel

floor 1의 코어. `KernelActor` (ζ-5c) — 단일 actor task. 한 agent당 하나.
- 9 invariant 중 6개 강제.
- 18 stage을 ROP pipeline으로 합성.
- 외부와는 *port trait*만 알고 통신.

### loop

use case별 *동작 양식 + 정책 묶음* crate. kernel 위 *얇은 정책 layer* — bundle 이 아닌 *adapter 선택 + policy + handle routing* wrapper.

loop 의 **3가지 본질 책임**:
1. **Policy bundle** — KernelHooks 5 hook 구현 (convert_to_llm / transform_context / before_tool / after_tool / should_stop) + I1/I3/I5 invariant 정책 (single-flight `RunToken`, cleanup 강도, injection timing).
2. **Adapter selection** — LlmClient / Clock / Tool / Persistence adapter 중 *어느 구현* 을 kernel 에 꽂을지 build-time wiring.
3. **Handle consumption + routing dispatch** — `KernelHandle` 받아 commands 송신 + events/commits/outcomes 수신 → *destination 외부 layer로 forward*. destination 자체 (Application / Adapter / Floor 2~5) 는 *loop 밖*.

loop 가 *직접 안 하는* 것:
- 사용자 상호작용 / UI 렌더링 / slash 명령 dispatch / persistence orchestration / error UX — **Application layer** (loop 위. UI 는 Application 안. `00-glossary.md` 의 `application` entry 참조)
- Tool / LlmClient / Clock / Persistence 구현 — Adapter layer (loop 아래)
- Compaction algorithm — Floor 3 (loop 의 `transform_context` 는 *호출처* 만)
- 외부 supervisor logic — **Application layer** (seogi 등 supervisor 가 task-loop 를 사용하는 application 의 한 형태)
- 결과 검증 / 출력 포맷 — Floor 4

> **naming note**: 이 layer 의 이름이 *4-step 정정* 됐다. FUG-22까지 *"driver"* (OS device driver 와 의미 충돌) → FUG-23 *"distro"* (Linux distribution 의 *두꺼운 bundle* 의미가 *얇은 정책 layer* 와 mismatch) → FUG-24 *"mode"* (use case 별 동작 양식 + 정책 묶음 의미) → FUG-53 *"loop"* (Application layer 도입 후 *mode* 의 *mutually exclusive 상태* 함의가 *동시 운용 현실* 과 mismatch 발견 — `loop` 가 *lifecycle 본질* 직접 표현). 자세한 배경 및 *event/dispatch loop 와의 의미 분리* + 4-step 표는 `00-glossary.md` 의 *loop* entry + *naming note* entry 참조.

### chat loop

| 항목 | 정책 |
|---|---|
| I1 flight | single-flight per session |
| I3 cleanup | explicit shutdown, 가벼운 cleanup |
| I5 injection | turn-boundary default + abort+enqueue로 preemption |
| sub-loop | **폐기 확정 (η-2d, FUG-32)** — η-2b max_turns 분리 + η-2c compaction/resume 슬롯 분리 + η-2d slash command pattern Application 위임 (+ `QuitBehavior` should_stop 슬롯 reference impl) 세 단계 후에도 *분기 별 정책 묶음 0* 확인. 각 정책이 *독립 setter / builder slot / ChatBehavior impl* 로 충분, sub-loop enum *도입 부재 영구화*. 자세: `docs/history/eta-2b-chat-mode-extensions.md` § 디자인 결정 § 2 / `docs/history/eta-2c-resume.md` § scope 정신 / `docs/history/eta-2d-slash-command.md` § 디자인 결정 § 6 |
| UX 모델 | Claude Code-like (streaming, tool panel, slash command). reference 구현 = `fug` 의 chat 진입 (`fug chat`; 구 `fug-chat-cli`, η-app FUG-33 → FUG-143 통합) — `docs/history/eta-app-chat-cli.md` |

### task loop

| 항목 | 정책 |
|---|---|
| I1 flight | single-flight per task instance |
| I3 cleanup | 무거운 cleanup, persistence 필수 |
| I5 injection | cancellation 우선, 추가 지시 없음 |
| 외부 supervisor | seogi 같은 task manager (외부 시스템) |
| 분기 탐색 | sub-agent spawn 도구로 표현 (실증: `fug-tools::subagent` — θ-2b, FUG-35; FUG-59 rename 후 sub-module) |
| 결과 추출 | loop가 transcript 마지막 메시지에서 파싱 |

### port / adapter 패턴

**Port**: trait. 외부에 *필요한 것*의 모양만 정의.
**Adapter**: port의 구체 구현. 실제 외부 시스템과 연결. *OS의 device driver에 정확 대응*하는 자리.

| Port (trait) | Adapter 구현 예 |
|---|---|
| `LlmClient` | `AnthropicAdapter`, `OpenAiAdapter`, `MockLlm`, `ProxyLlm` |
| `Tool` | `BashTool`, `ReadFileTool`, `MyCustomTool` |
| `KernelHooks` | `ChatHooks`, `TaskHooks`, `MockHooks` |
| `Clock` | `RealClock` (`tokio::time` 사용), `MockClock` (테스트) |

kernel은 port만 알고, 어떤 adapter가 꽂혔는지 *모름*.

#### Adapter crate 정책 — **per-trait crate + provider sub-module** (FUG-28)

같은 trait 의 adapter 구현체들은 **하나의 crate 안 형제 sub-module** 로 묶인다. 다른 trait 의 구현체는 *별 crate*.

| Trait | Adapter crate | Provider/구현 (sub-module 또는 형제 entry) |
|---|---|---|
| `LlmClient` | `fug-llm` | `anthropic/`, (향후) `openai/`, `bedrock/` 등 — feature flag (`anthropic`, `openai`, ...) 로 게이트 |
| Persistence | `fug-jsonl-persister` (현재 단일), 향후 통합 시 `fug-persistence` 검토 | jsonl, (향후) sqlite 등 |
| `Tool` | `fug-tools` (sub-module 별 1 Tool 군 — `subagent` / `bash` / `read` / `write` / `edit`; FUG-59 rename + 통합) | sub-module 별 |

근거:
- **사용자 ergonomics** — 같은 trait 의 여러 구현 (LLM provider 비교 / fallback 등) 을 *1 dependency entry* 로 사용. `[dependencies] fug-llm = { features = ["anthropic", "openai"] }`.
- **개발자 ergonomics** — provider N 개 = release / version / CI matrix 1× (vs N×). 새 provider 추가 = 새 sub-module + feature, 단일 PR.
- **clean abstraction** — *같은 trait 구현은 같은 crate 의 형제*. import 경로 `use fug_llm::{anthropic::*, openai::*}` 가 자가 설명.
- **§ 4 외부 의존 격리** — feature flag + `default-features = false` + optional dep 로 unused provider 의존 0. fug-kernel / fug-types / loop crate 의 `cargo tree` 에 provider HTTP/SDK 출현 0 (회귀 검증).

본 정책은 *현재 LLM 에만 적용* — Persistence / Tool 의 통합 정책은 그 trait 의 두 번째 구현 task 진입 시점에 *자연 결정* (YAGNI). FUG-38 의 "같은 자리에 속한 것은 같은 자리, 다른 자리에 속한 것은 분리" 정신 정합.

### 다른 loop 후보 (향후)

현재 chat/task만 우선 구현. 다음은 모두 *현재 API로 가능*하다고 검증됨:

| 후보 | 정책 차이 |
|---|---|
| Replay loop | LlmClient를 recording replayer로 구현, deterministic 재생 |
| Eval loop | 다중 kernel 인스턴스 spawn, 통계 집계 |
| Server loop | chat loop의 multi-tenant deployment |
| Scheduled loop | task loop + cron trigger |
| Webhook loop | task loop + event source |
| Pair loop | 두 kernel 인스턴스를 묶는 새 패턴 |
| Embedded loop | sync function API로 wrap |

## 결정 이유 (Rationale)

### 왜 kernel + loop 분리

자율 에이전트의 *공통 코어*와 *use case별 차이*가 있음:
- 공통: invariant 강제, stage pipeline, port 추상화
- 차이: single-flight 정책, cleanup 정책, injection 정책, UX

pi-agent-core는 한 `Agent` 클래스에 둘 다 욱여넣어 use case별 customization이 어려움. 우리는 *명시적 분리*로 chat/task가 *같은 kernel*을 다르게 사용.

### 왜 loop가 I1/I3/I5

이 셋은 *use case에 따라 답이 다름*:
- I1: chat은 single-flight per session, eval은 multi-instance
- I3: chat은 가벼운, task는 무거운 cleanup
- I5: chat은 turn-boundary 충분, task는 cancellation 우선

kernel이 이걸 결정해버리면 한 정책에 *잠김* — 다른 loop 추가 시 kernel 수정 필요. 정책을 loop로 위임하면 kernel은 *메커니즘만 제공* (typestate RunToken은 loop가 정의, kernel은 단지 mailbox + 명령 처리).

### 왜 port / adapter 패턴

floor 1을 *작고 외부 의존 없게* 만들기 위해. kernel crate에 anthropic-sdk 같은 외부 crate를 *직접 의존* 안 함. trait만 정의하고, adapter는 별 crate 또는 사용자 측에서.

장점:
- 테스트 (mock adapter)
- 다중 provider (anthropic ↔ openai 변경, kernel 코드 0줄 수정)
- 의존 가벼움
- runtime 추상화 (Clock port로 테스트에서 시간 mock)

### 왜 chat/task 두 loop 우선

검증한 9개 loop use case (chat/task + 후속 7) 중 우선 구현 2종:
- chat: 가장 흔한 사용 패턴 (interactive)
- task: chat의 정반대 (autonomous, headless)

이 둘이 *spectrum의 양 끝*. 둘이 동작하면 다른 loop는 *변종*으로 표현 가능 (Server = chat의 multi-tenant, Scheduled = task + cron 등). MVP는 두 끝만 잡고 중간/변종은 향후.

### 왜 분기 탐색이 kernel 아닌 도구

분기 탐색의 *결정권은 agent 자신*. 외부 supervisor가 *미리* "분기해라"고 명령하는 게 아니라, agent가 진행 중 판단으로 분기 여부 결정. 이를 표현하는 가장 자연스러운 방식은 agent가 *도구를 통해 sub-agent를 spawn*하는 것 — Unix fork 모델과 정합.

대안 (kernel에 분기 primitive 추가)은 kernel을 무겁게 만듦. 도구 + 외부 supervisor의 응용 layer로 충분.

본 명제의 *실증*: `fug-tools::subagent` (θ-2b, FUG-35; FUG-59 rename 후 sub-module) — `SubAgentTool<C>` (`Tool` trait impl) + `SubAgentFactory<C>` (async trait, 매 호출 fresh kernel actor) + `SubAgentArgs` / `SubAgentResult` (LLM wire). kernel API 추가 0, 재귀 spawn 은 factory 합성만으로 자연 표현. 자세는 `docs/concept/00-glossary.md § sub-agent` + `docs/history/theta-2b-subagent-tool.md`.

## 코드 (Code)

*ζ-3 (fug-kernel skeleton) + η/θ 단계에서 작성.*

예상 모듈 구조:
- `fug-kernel/src/actor.rs` — KernelActor 본체
- `fug-kernel/src/handle.rs` — KernelHandle (외부 노출 API)
- `fug-kernel/src/ports/` — LlmClient, Tool, KernelHooks, Clock trait
- `fug-loop/src/chat/mod.rs` — `IdleChat` / `ActiveChat` typestate + `ChatHooks` impl (η-1 채택)
- `fug-loop/src/task/mod.rs` — `IdleTask` / `ActiveTask` typestate + `TaskHooks` impl (θ-1 채택)
