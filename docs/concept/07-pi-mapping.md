# pi-agent-core Mapping (pi 매핑)

> pi-agent-core의 모든 핵심 기능이 우리 디자인 어디에 위치하는지의 매핑.

## 개념 (Concept)

### 6 카테고리 분류

| 카테고리 | 개수 | 의미 |
|---|---|---|
| Direct mapping | 20+ | pi 개념과 우리 개념이 1:1, 역할 거의 같음 |
| Decomposed (1→다수) | 4 | pi 한 개념이 우리 여러 개념으로 분해 |
| Bundled (다수→1) | 3 | pi 여러 개념이 우리 한 개념으로 통합 |
| Eliminated | 7 | pi 있고 우리 없음 (의도적) |
| Newly added | 11 | 우리만 있음 (Rust 활용 또는 디자인 강화) |
| Out of scope | 7 | pi 있지만 우리 floor 1 밖 (다른 floor) |

### 1. Direct mapping

| pi 개념 | 우리 매핑 | 비고 |
|---|---|---|
| `streamFn: StreamFn` | `LlmClient` trait | 함수→trait, 명시 deadline/cancel 추가 |
| `AgentMessage` (union) | `AgentMessage<C>` (enum) | Custom은 generic |
| `AgentEvent` (union) | `AgentEvent<C>` (enum) | variant 거의 같음 |
| `AgentTool<TParameters>` | `Tool` trait | 약간 다름 (cancel safety 추가) |
| `AgentToolCall` | 같은 이름 | content block에서 추출 |
| `AgentToolResult<T>` | `ToolResult<T>` | 동일 |
| `AgentContext` | `RunState` 안 필드 | 의미 동일 |
| `agentLoop()` 함수 | kernel actor의 run | 함수 → actor |
| `Agent.steer(msg)` | `KernelCommand::Steer` | mpsc로 |
| `Agent.followUp(msg)` | `KernelCommand::FollowUp` | 동일 |
| `Agent.abort()` | `CancellationToken.cancel()` | 별도 token (추가 1) |
| `Agent.prompt(msg)` | `KernelCommand::Start` | mpsc로 |
| `Agent.continue()` | `KernelCommand::Resume` | 단 의미 분리 |
| `Agent.waitForIdle()` | outcomes mpsc + JoinHandle | 두 단계 |
| `Agent.subscribe(listener)` (관찰용) | `events: broadcast::Receiver` | broadcast 구독 |
| `convertToLlm` | `KernelHooks::convert_to_llm` | trait method |
| `transformContext` | `KernelHooks::transform_context` | 동일 |
| `beforeToolCall` / `afterToolCall` | `KernelHooks::before_tool` / `after_tool` | 동일 |
| `shouldStopAfterTurn` | `KernelHooks::should_stop` | 동일 |
| `stopReason: "error"\|"aborted"` | `Stop::StreamError` / `Stop::StreamAborted` (Hard) | type 격상 |
| `toolExecution: "parallel"\|"sequential"` | `KernelConfig.tool_execution` | 동일 |
| `executionMode` (per-tool) | `Tool::execution_mode()` | 동일 |
| `prepareArguments` | `Tool::prepare_arguments()` (옵션) | 동일 |

### 2. Decomposed (pi 1 → 우리 다수)

#### pi `Agent` class → KernelActor + KernelHandle + Loop

| pi `Agent`의 책임 | 우리 위치 |
|---|---|
| transcript 소유 | KernelActor 내부 |
| `prompt`/`continue` 메서드 | loop의 typestate API |
| `steer`/`followUp` 큐 | KernelCommand mpsc |
| `subscribe(listener)` 관리 | broadcast::Sender |
| streaming partial 추적 | KernelActor의 stage 내부 |
| single-flight 강제 | loop의 RunToken |
| hook 호출 | KernelActor가 trait 호출 |
| 종료 정리 | loop의 explicit shutdown |
| API key 갱신 | LlmClient adapter 내부 |
| 에러 fake event 합성 | 불필요 (errors-as-data) |

→ pi의 *한 클래스*가 우리에선 *kernel/loop/adapter* 셋으로 갈라짐.

#### pi `AgentLoopConfig` → 여러 곳

| pi 필드 | 우리 위치 |
|---|---|
| `model: Model<any>` | `LlmRequest.model` (request 마다) |
| `reasoning` (thinkingLevel) | `LlmRequest.thinking` |
| `sessionId` | `LlmRequest.session_id` |
| `transport`, `thinkingBudgets`, `maxRetryDelayMs` | LlmClient adapter 내부 |
| `getApiKey` | LlmClient adapter 내부 |
| `convertToLlm`, `transformContext` 등 | `KernelHooks` trait |
| `toolExecution` | `KernelConfig` |
| `getSteeringMessages` / `getFollowUpMessages` | mpsc commands (push 모델) |

#### pi transcript (`state.messages`)

pi: 단일 mutable array. agentLoop가 push, Agent.processEvents가 또 push.

우리: KernelActor가 *유일한 owner*. 외부는 commits broadcast / events broadcast로만 봄.

#### pi `subscribe(listener)` → Observer + Hook 분리

pi: 단일 콜백 메커니즘. listener가 sequential await로 *barrier* 역할 동시에.

우리: 
- Observer: broadcast 구독자 (lossy, 비차단)
- Hook: KernelHooks trait callback (blocking, 결정점)

### 3. Bundled (pi 다수 → 우리 1)

#### LLM provider 디테일 → LlmClient adapter 안

pi: streamFn + transport + getApiKey + thinkingBudgets + maxRetryDelayMs (Agent 필드 여럿).

우리: LlmClient adapter 구현 안에 캡슐화. kernel 모름.

#### 기본 메시지 타입 → LlmMessage enum

pi: UserMessage, AssistantMessage, ToolResultMessage 별도 타입.

우리: `LlmMessage = enum { User | Assistant | ToolResult }`.

#### CustomAgentMessages → generic `C: CustomMsg`

pi: declaration merging — 모듈 augmentation.

우리: generic parameter — 컴파일 타임 명시.

### 4. Eliminated (pi 있고 우리 없음)

| pi 개념 | 우리 처리 | 이유 |
|---|---|---|
| **declaration merging** | generic `C` | Rust에 없음, generic이 더 안전 |
| **two-phase shutdown** | explicit `shutdown()` | AsyncDrop 없음, listener-owned join 명확 |
| **listener registration order의 barrier** | 없음 | hook과 observer 분리 |
| **`currentContext.messages` 스크래치 mutation** | 없음 | actor만 transcript 소유 |
| **`reset()` 메서드** | 없음 | 새 KernelHandle 만들기 |
| **`continue()` 오버로드** (3가지 의미) | 분리: Resume + loop 큐 drain | 의미별 분리 |
| **fake error event 합성** | 없음 | errors-as-data가 모든 에러 데이터화 |

### 5. Newly added (우리만 있음)

| 우리 추가 | 동기 |
|---|---|
| `Stop` enum (Hard/Soft) | 종료 enumerable + 분류 |
| `Partial<M>` / `Committed<M>` 타입 | I2 컴파일 강제 |
| typestate validation chain | I9 컴파일 강제 |
| `Tool::cancel_safety()` 메서드 + loop의 register 검증 | cancel safety loop 정책 (chat: Safe만, task: 모두) |
| `Clock` port | testability + 시간 mock |
| `RunToken` typestate (loop) | I1 single-flight 컴파일 강제 |
| boundary task 패턴 | commits backpressure 격리 |
| multi-channel API | lossless를 API로 박음 |
| Hook deadline + default decision | hook hang 방지 |
| Tool deadline + cancel grace | tool hang 방지 |
| ready barrier | 초기 이벤트 유실 방지 |
| port 추상화 (4 trait) | 외부 의존 격리 |

### 6. Out of scope — pi의 harness 디렉토리

pi의 `packages/agent/src/harness/`는 *코딩 에이전트 제품* 레이어. 우리 floor 1 밖.

| pi harness 항목 | 우리 위치 |
|---|---|
| `compaction/` | floor 3 (자원/회복) |
| `session/` (jsonl, memory persistence) | loop + floor 2/3 |
| `factory.ts` | loop 코드 |
| `system-prompt.ts`, `prompt-templates.ts` | loop 도메인 로직 |
| `skills.ts` (slash command) | chat loop 기능 |
| `execution-env.ts` (cwd, env vars) | floor 0 (도구 구현 영역) |
| `utils/shell-output.ts`, `truncate.ts` | 도구/유틸 |
| `agent-harness.ts` | loop 통합 코드 |

→ pi가 한 패키지에 묶었던 게 우리는 *floor별로 갈라짐*.

> **fug 측 dumping ground 부재** (FUG-38) — pi 의 harness 디렉토리에 해당하는 *별도 utility crate* 자리는 fug 에 없음. 초기에 검토했던 `fug-harness` (구 ι-1) 는 4 후보 helper (boundary task / jsonl persister / hook deadline / compaction) 의 자연 자리를 추적한 결과 *모을 대상 0* 으로 판명, phase 자체와 함께 폐기. 자세히는 `00-glossary.md` *loop* entry 의 "공유 패턴의 자리" + `tech-spec.md § 6` 의 ι phase 폐기 인용.

### pi의 4개 내재 문제 해소

매핑 결과로 검증되는 4개 해소:

1. **이중 transcript** → actor 단독 소유 (decomposed 4 참조)
2. **listener barrier hack** → hook/observer 분리 (decomposed 4)
3. **continue() 오버로드** → Resume + 큐 drain 분리 (eliminated)
4. **에러 fake 합성** → errors-as-data가 모든 에러 데이터화 (eliminated)

## 결정 이유 (Rationale)

### 왜 매핑 검증을 했는가

디자인 검증의 한 방법. *모든 pi 핵심 기능*이 우리 디자인 어디에 있는지 추적 가능해야 함:
- 빠뜨린 기능 없는지
- 위치 이동이 합당한지 (decomposed/bundled)
- 제거(eliminated)가 의도적인지 (idea가 아닌 *의도된 단순화*)
- 새로 추가(newly added)가 *invariant 강제 또는 사용자 목표*에 기여하는지

### 왜 harness가 floor 1 밖

pi의 harness는 *코딩 에이전트 제품* 패턴. 우리 fug는 *코어 라이브러리*. 두 책임이 다름:
- floor 1 (fug): 어떤 자율 에이전트든 공유하는 invariant + 메커니즘
- floor 2~5 + loop: 특정 use case의 정책 + 도메인 로직

pi의 harness를 fug-kernel에 끌어오면 사용자 목표 *"floor 1 작음"* 위반. 그래서 명시적 분리.

### 어떤 매핑이 가장 흥미로운가

**Decomposed**가 가장 의미 깊음 — pi의 *한 책임*이 우리에선 *3~4개 자리*로 갈라짐. 이게 pi의 4개 내재 문제 해소의 핵심.

특히 `Agent` class의 분해:
- transcript 소유 = actor
- 사용자 API = loop  
- LLM/tool 디테일 = adapter

이 3분할이 우리 아키텍처의 *기본 골격*.

## 코드 (Code)

*매핑 자체는 코드 없는 검증 작업. 우리 디자인의 pi 대응 위치는 다른 문서 (특히 02-architecture, 04-stages)에 분포.*

ζ에서 코드 작성 시 이 매핑을 reference로 사용 — *pi의 X 기능을 어디에 구현하는가* 확인.
