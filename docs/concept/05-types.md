# Types (타입 모델)

> Stop, StageItem, StageCtx, typestate chain 4개. 컴파일 타임 강제의 본체.

## 개념 (Concept)

### Stop enum (I7 + I6)

```
enum Stop:
    // Hard variants (즉시 finalize, follow-up/steering 큐 무시)
    StopAfterTurn         // shouldStopAfterTurn hook이 true (B8)
    StreamError { msg }   // LLM stream 에러 (B3)
    StreamAborted         // LLM stream abort 신호 (B3)
    ExternalAbort         // 외부 abort 신호 (어느 stage든)
    InvalidResume         // Resume의 last message가 부적합 (A1)
    // Soft variants (A3가 follow-up 큐 확인 후 결정)
    NoToolCalls           // assistant가 toolCall 없이 종료 (B4)
    AllToolsTerminate     // batch 모든 tool이 terminate=true (B6)

impl Stop:
    fn is_hard(&self) -> bool {
        // exhaustive match — 새 variant 추가 시 컴파일러 강제. wildcard 금지.
        match self {
            Self::StopAfterTurn
            | Self::StreamError { .. }
            | Self::StreamAborted
            | Self::ExternalAbort
            | Self::InvalidResume => true,
            Self::NoToolCalls
            | Self::AllToolsTerminate => false,
        }
    }
```

**Hard variants**: 즉시 finalize, follow-up/steering 큐 무시.
**Soft variants**: A3가 follow-up 큐 확인 후 결정 (있으면 inner loop 재진입).

A3에서 `if stop.is_hard() { finalize } else { check_followup }`.

**Required practice**: `is_hard()`는 *exhaustive match*로 작성. wildcard `_` 금지. 새 variant 추가 시 컴파일러가 case 추가 강제.

### StageItem enum (Turn-Stage가 yield하는 항목)

```rust
pub enum StageItem<C: CustomMsg> {
    Event(AgentEvent<C>),                  // events broadcast로
    Commit(Committed<AgentMessage<C>>),    // commits mpsc로 (+ derived MessageEnd 이벤트)
    Stop(Stop),                            // 종료 신호. 이 이후 stream 종료.
}
```

평탄 3-variant. kernel routing이 match로 채널 분배:
- `Event` → events broadcast
- `Commit` → commits mpsc + 자동으로 events에도 MessageEnd
- `Stop(s)` → `drive_stage`가 `Err(s)` 반환 → ROP `?` short-circuit

*stream 자연 종료* = Continue (다음 stage로). explicit Continue marker 불필요.

`StageResult` type alias:
```rust
/// stage pipeline 결과. `Err`은 *실패*가 아닌 *루프 종료 신호* (ROP secondary track).
pub type StageResult = Result<(), Stop>;
```

ControlFlow 중첩 (`Done(ControlFlow<Stop, ()>)`)을 폐기한 이유:
- stable Rust에서 `ControlFlow`의 `Try`/`?` 미지원
- ROP 합성은 `Result<(), Stop>`로 표현
- `Err(Stop)`은 *종료 신호* — ROP secondary track

Run-Stage와 Tool-Stage는 `StageItem` 안 씀 (stream 반환 안 함). `04-stages.md` 참조.

### StageCtx

```rust
pub struct StageCtx<'a, C: CustomMsg> {
    pub cancel: &'a CancellationToken,
    pub hooks: &'a dyn KernelHooks<C>,
    pub clock: &'a dyn Clock,
    pub llm: &'a dyn LlmClient,
    pub tools: &'a ToolRegistry,
    pub config: &'a KernelConfig,
    pub events: &'a broadcast::Sender<AgentEvent<C>>,
    pub commits: &'a mpsc::Sender<Committed<AgentMessage<C>>>,
}
```

Turn-Stage 시그니처 (stream 반환):
```rust
pub fn turn_stage_xx<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>>;
```

Run-Stage 시그니처 (orchestration, stream 아님):
```rust
pub async fn a1_setup<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>, cmd: KernelCommand<C>) -> StageResult;
pub async fn a2_run_turn_loop<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>) -> Stop;
pub async fn a4_finalize<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>, stop: Stop) -> RunOutcome<C>;
```

Tool-Stage 시그니처 (B5 내부 helper, stream 아님):
```rust
pub async fn process_tool_call<C: CustomMsg>(
    call: UnvalidatedCall,
    call_id: ToolCallId,
    ctx: &ProcessToolCtx<'_, C>,
) -> ToolResult<serde_json::Value>;

pub struct ProcessToolCtx<'a, C: CustomMsg> {
    pub registry: &'a ToolRegistry,
    pub hooks: &'a dyn KernelHooks<C>,
    pub config: &'a KernelConfig,
    pub cancel: &'a CancellationToken,
}
```

`ProcessToolCtx` 는 `StageCtx` 와 동일 *reference bundle* 패턴 — B5 가 batch 단위로 한 번 조립 후 toolCall 마다 재사용. 단일 lifetime `'a` (kernel actor task 수명에 묶임). ctx 자체 immutable, 모든 필드 reference라 cheap.

### Typestate chain 5개

#### 1. Partial vs Committed (I2)

```
struct Partial<M>(M)         // 외부 생성 가능, transcript 진입 불가
struct Committed<M>(M, ...)  // private constructor, transcript에만

impl<M> Partial<M> {
    fn commit(self) -> Committed<M> { ... }  // self 소비
}
```

`transcript.append(committed)` — Committed만 받음. `Partial<M>` 넘기면 컴파일 에러.

#### 2. Validation chain (I9)

ζ-5a 박힘 — fug-kernel pipeline 이 `&dyn ErasedTool` 경유라 `A = serde_json::Value` *단일 instantiation*. typed 경로 (외부 loop 가 typed Tool 직접 호출) 진입점은 현 시점 부재.

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnvalidatedCall { pub tool_name: String, pub raw_args: String }

#[non_exhaustive]
pub struct ValidatedCall<A> { pub tool_name: String, pub args: A }

#[non_exhaustive]
pub struct PermittedCall<A> { pub args: A }

impl UnvalidatedCall {
    pub fn validate(self, tool: &dyn ErasedTool) -> Result<ValidatedCall<Value>, ToolError>;
}
impl ValidatedCall<Value> {
    pub async fn check_permission<C: CustomMsg>(
        self, hooks: &dyn KernelHooks<C>, hook_ctx: &HookCtx<'_>, permission_deadline: Option<Duration>,
    ) -> Result<PermittedCall<Value>, ToolError>;
}
impl PermittedCall<Value> {
    pub async fn execute(
        self, tool: &dyn ErasedTool, ctx: &ToolExecCtx<'_>,
        tool_deadline: Duration, cancel_grace: Duration,
    ) -> Result<Value, ToolError>;
}
```

`UnvalidatedCall.execute()` — 메서드 *없음*. 검증 안 하고 실행 = 컴파일 에러. 마찬가지로 `ValidatedCall<A>.execute()`, `PermittedCall<A>.check_permission()` 도 부재 — 각 단계 건너뛰기 = 컴파일 에러 (회귀 `compile_fail` doctest 3 개).

`Result` 의 Err 가 *단계별로 특정 ToolError variant 만* 발생하는 게 아니라 *전체 ToolError* — 예: `check_permission` 은 `Blocked` + `Cancelled` 둘 다 가능. typestate 의 *진입점 강제* 와 *failure variant 좁힘* 은 직교한 책임이라 *후자는 ToolError enum 의 표현력에 위임*.

#### 3. RunToken (I1, loop 측)

```
struct IdleLoop { /* ... */ }
struct ActiveLoop { /* ... */ }

impl IdleLoop {
    fn start(self, prompts: ...) -> ActiveLoop;  // self 소비
}
impl ActiveLoop {
    async fn outcome(self) -> (IdleLoop, RunOutcome);  // self 소비, idle 복귀
    fn steer(&self, msg);   // run 진행 중 가능
    fn abort(&self);
}
```

`ActiveLoop`가 살아있는 동안 `start()` 못 부름 (메서드가 IdleLoop에만 있음).

#### 4. ReadyHandle vs ActiveHandle (추가 4)

```
struct ReadyHandle<C> { ... }
struct ActiveHandle<C> {
    pub commands: mpsc::Sender<KernelCommand<C>>,
    ...
}

impl ReadyHandle<C> {
    async fn ready(self) -> ActiveHandle<C>;  // self 소비, 이때부터 명령 처리
}
```

명령 sender는 `ActiveHandle`에만. ready 호출 전 명령 송신 불가.

### Cancel safety (typestate 아님 — runtime check)

cancel safety는 *Tool trait의 메타데이터 메서드*. loop의 정책 검증은 *register 시점 runtime check*.

```
enum CancelSafety { Safe, Unsafe, RequiresCleanup }

trait Tool {
    fn cancel_safety(&self) -> CancelSafety { CancelSafety::Safe }  // default Safe
    // ...
}

// chat loop — register 시 정책 검증
impl ChatToolRegistry {
    fn register<T: Tool>(&mut self, tool: T) -> Result<(), ToolRegistryError> {
        if tool.cancel_safety() != CancelSafety::Safe {
            return Err(ToolRegistryError::UnsafeNotAllowed { tool_name: tool.name() });
        }
        // ...
        Ok(())
    }
}

// task loop — Unsafe도 허용 (정책 차이)
impl TaskToolRegistry {
    fn register<T: Tool>(&mut self, tool: T) { /* 정책 검증 없음 */ }
}
```

**Required practice**: chat loop의 register는 *test로 exercise* (Safe accept + Unsafe reject 둘 다).

이전 디자인의 `SafeTool`/`UnsafeTool` marker trait은 *얕은 컴파일 강제* (registry 시점 한 곳)였고, runtime check가 *동등 효과 + 도구 작성자 부담 ↓*라 폐기.

### CustomMsg trait

```
trait CustomMsg: Clone + Send + Sync + 'static {}

struct NoCustom;
impl CustomMsg for NoCustom {}
```

kernel은 C를 *opaque*로 다룸. routing/의미 부여는 loop의 KernelHooks 책임. Serialize 같은 추가 trait는 *loop bound* (`C: CustomMsg + Serialize`).

### 전체 generic 파라미터 흐름

```
C: CustomMsg
   │
   ▼
AgentMessage<C>, AgentEvent<C>, Committed<AgentMessage<C>>
   │
   ▼
StageItem<C>, StageCtx<'_, C>
   │
   ▼
KernelHandle<C>, KernelCommand<C>, KernelHooks<C>
```

C가 거의 모든 타입에 흐름. 단 `Stop`은 non-generic (variant들이 C를 안 들고 있음 — L1 정정).

## 결정 이유 (Rationale)

### 왜 Stop이 평탄 enum + exhaustive method (중첩 enum 폐기)

원래 안: `Stop = Hard(HardStop) | Soft(SoftStop)` 중첩.

선택: 평탄 enum + `is_hard()` exhaustive match 메서드.

이유:
- Hard/Soft 분기는 *얕은 enforcement* (A3 한 곳, 가능하면 loop 사용 application 의 UI 한 곳). *얕은 컴파일 강제*는 runtime 등가물과 가치 차이 작음.
- 중첩의 비용 (3 enum 정의, 2단계 매칭, `Stop::Hard(HardStop::StopAfterTurn)`의 verbosity)이 *명시 가치*보다 큼.
- 진화 안전성은 `is_hard()`의 *exhaustive match* (wildcard 금지)로 동등 보장 — 새 variant 추가 시 컴파일 에러로 case 추가 강제.
- Rust 관용에 더 가까움 (`std::io::Error`의 `kind()` 같은 패턴).

### 왜 Stop이 non-generic (L1 정정)

모든 variant가 C를 안 들고 있음:
- StopAfterTurn, StreamError { msg: String }, StreamAborted, ExternalAbort, InvalidResume (Hard)
- NoToolCalls, AllToolsTerminate (Soft)

→ Stop generic 파라미터 불필요. 단순화.

### 왜 StageItem이 평탄 3-variant (ControlFlow 폐기)

대안1: stage가 (event 채널, commit 채널, control 채널)로 따로 emit. → 효과가 시그니처에 안 보임. 폐기.

대안2: `Done(ControlFlow<Stop, ()>)` 중첩 (원래 안). → stable Rust에서 `?` operator 미지원. ROP 합성 verbose. 폐기.

선택: **평탄 3-variant (`Event`/`Commit`/`Stop`) + `StageResult = Result<(), Stop>` ROP 합성**.

이유:
- stage가 *효과를 시그니처로 노출* — event/commit yield 시점이 순서대로 보존
- 종료 신호 `Stop`이 *stream item으로 명시* — 자연 종료 = Continue
- `drive_stage`가 `StageItem` → `StageResult` 변환 → 함수 합성은 `?` operator로 ROP-clean
- `Err(Stop)`은 *실패가 아닌 종료 신호* (doc + type alias로 의도 명시)

### 왜 typestate chain 4개

각각이 *별도의 invariant 또는 정책*을 컴파일 타임 강제:
- 1: I2 (commit 의미론) — **깊은** typestate (transcript, event, outcome, persistence 등 다수 함수가 의존)
- 2: I9 (도구 실행 단계) — **깊은** typestate (각 단계의 여러 함수)
- 3: I1 (loop의 single-flight) — 중간 깊이 (loop API 표면의 4~5 메서드)
- 4: 추가 4 (ready barrier) — **얕은** typestate (`commands` 접근 한 자리). 비용 작음 (메서드 한 번)이라 유지.

원래 후보였던 5번 (`SafeTool`/`UnsafeTool` marker)는 *얕은 컴파일 강제 + 도구 작성자 부담*이라 폐기 → cancel safety는 Tool method + runtime check로 전환 (위 "Cancel safety" 섹션 참조).

깊은 typestate는 *수십 곳의 runtime check를 대체*하므로 가치 큼. 얕은 typestate는 비용/가치 비교 필요.

### 왜 CustomMsg가 opaque

kernel이 C를 *해석*하지 않게 함. C에 무엇이 있든 kernel은 *그냥 들고 다님*. 의미는 loop의 hook (특히 convert_to_llm)이 부여.

장점:
- kernel이 C에 *결합되지 않음* — 다양한 도메인 메시지 자유롭게 추가
- Serialize 같은 trait를 강요 안 함 — 영속화 필요한 loop만 bound 추가
- generic 폭발 없음

단점: kernel이 C로 뭔가 *지능적인 routing* 못함. 이건 hook의 책임이라 OK.

### 왜 단일 lifetime

actor가 *단일 task*라 모든 reference의 lifetime이 *하나로 묶임*. 복잡한 lifetime 분기 없음. `StageCtx<'a, C>`로 단순.

복잡한 lifetime 시도 (예: `<'a, 'b>`)는 actor 내부에서 의미 없음.

## 코드 (Code)

### ζ-2 완료 (fug-types)

위치 → 산출 타입:
- `fug-types/src/stop.rs` — `Stop` (평탄 enum + `is_hard()`)
- `fug-types/src/commit.rs` — `Partial<M>` / `Committed<M>` typestate (private inner)
- `fug-types/src/custom.rs` — `CustomMsg` trait, `NoCustom`
- `fug-types/src/ids.rs` — `MessageId`, `ToolCallId` (newtype)
- `fug-types/src/content.rs` — `TextBlock`/`ThinkingBlock`/`ToolCallBlock` + `ContentBlock` enum
- `fug-types/src/message.rs` — `Usage`, `LlmStopReason`, `AssistantMessage`, `AgentMessage<C>`
- `fug-types/src/event.rs` — `AgentEvent<C>`, `MessageRef<C>` (Arc 기반)
- `fug-types/src/tool.rs` — `ToolResult<D>`, `ToolError`, `ToolSchema`, `CancelSafety`, `BlockReason`, `ToolResultOverride`
- `fug-types/src/llm.rs` — `LlmRequest`, `LlmMessage`, `LlmContent`, `ThinkingLevel`

(Tool trait, KernelHooks 등 *행위* 타입은 ζ-3 으로 이전.)

### LlmMessage / LlmContent 시그니처 (ζ-2 확정)

`ToolResult` variant 는 `AgentMessage::ToolResult` 와 같은 *튜플 패턴* 으로 통합. `convert_to_llm` 변환이 *재포장* 형태로 자연스러워짐.

```rust
pub enum LlmMessage {
    System { content: String },
    User { content: String },
    Assistant { content: Vec<LlmContent> },
    /// AgentMessage::ToolResult 와 같은 튜플 패턴.
    ToolResult(ToolResult<String>),
}

pub enum LlmContent {
    Text { text: String },
    ToolCall { id: ToolCallId, name: String, arguments: String },
    Thinking { text: String, signature: Option<String> },
}
```

`LlmContent` 는 `content::ContentBlock` 과 *의도적 분리* (LLM 경계 vs transcript 진화 방향 다를 수 있음 — 예: cache breakpoint 메타).

### ζ-3 예상 위치 (fug-kernel skeleton)

- `fug-kernel/src/typestate/call.rs` — `UnvalidatedCall`/`ValidatedCall<A>`/`PermittedCall<A>` (typestate chain 2 — `Committed` 와 같은 private inner 패턴)
- `fug-kernel/src/typestate/handle.rs` — `ReadyHandle`/`ActiveHandle`
- 각 loop crate — `IdleLoop`/`ActiveLoop` (RunToken)
