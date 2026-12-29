# Deferred (미결 / 이월)

> ζ로 이월된 미세 결정 + 미해결 16건의 분류.

## 개념 (Concept)

### ζ로 이월된 미세 결정 (디자인 단계 안 끝남, 코드 작성 중 결정)

#### 0. MessageRef<C> 통합 read-only view ✅ 결정 (ζ-2)

**선택: owned enum + Arc** — broadcast 호환성 + 패턴 매칭 강제 + Arc cheap clone.

```rust
#[derive(Clone)]
pub enum MessageRef<C: CustomMsg> {
    Partial(Arc<Partial<AssistantMessage>>),
    Committed(Arc<Committed<AgentMessage<C>>>),
}
```

(a) lifetime enum은 `broadcast::Sender(256)`의 `Clone + 'static` 요구와 충돌하여 폐기.

#### 1. LlmRequest 구조 ✅ 결정 (ζ-2)

**선택: Typed superset + `#[non_exhaustive]` + `LlmRequest::new(model)` 생성자**. *우리 loop가 활용할 것만* 시작 필드, 후속 추가 nondisruptive.

```rust
#[non_exhaustive]
pub struct LlmRequest {
    pub model: String,
    pub system_prompt: Option<String>,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolSchema>,
    pub stop_sequences: Vec<String>,
    /// None = provider default 위임. Some(v) = 명시 값.
    pub max_tokens: Option<u32>,
    /// None = provider default 위임. Some(v) = 명시 값.
    pub temperature: Option<f32>,
    pub thinking: ThinkingLevel,
}

impl LlmRequest {
    /// `#[non_exhaustive]` 우회 생성자 — 외부 crate 가 유일하게 쓰는 진입점.
    pub fn new(model: impl Into<String>) -> Self { /* ... */ }
}
```

`session_id`, `top_p` 등은 실 활용 시점에 추가. provider 누설(`enum LlmRequest::Anthropic(...)`)은 § 4 위반으로 폐기.

**`thinking` 이 non-Option 인 이유**: `ThinkingLevel::Off` 가 자체적으로 "비활성"을 표현하므로 `None` 과 `Some(Off)` 가 의미 중복. `#[derive(Default)]` 로 `Off` 를 디폴트 부여. `max_tokens`/`temperature` 는 `None` = provider default 위임이라 의미 분리 — `Option` 유지.

#### 2. AssistantMessage 내부 구조 ✅ 결정 (ζ-2)

**선택: typed struct per variant** (`TextBlock`/`ThinkingBlock`/`ToolCallBlock`). content block array + interleaving 보존.

```rust
pub struct AssistantMessage {
    pub id: MessageId,
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<LlmStopReason>,
    pub usage: Option<Usage>,
}
pub enum ContentBlock {
    Text(TextBlock),
    Thinking(ThinkingBlock),
    ToolCall(ToolCallBlock),
}
pub struct ToolCallBlock { pub id: ToolCallId, pub name: String, pub arguments: String }
```

분리 필드 모델은 interleaving 손실 (예: `[Text, ToolCall, Text, ToolCall]`)로 폐기.

#### 3. MessageId / ToolCallId 타입 ✅ 결정 (ζ-2)

**선택: newtype wrapper + `pub` field**. 인자 순서 혼동 차단. ergonomic은 `Display`/`AsRef<str>` 표준 부착.

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MessageId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ToolCallId(pub String);
```

검증 로직 필요 시 후속 private constructor로 진화 (현재 검증 없음 → YAGNI).

#### 4. Hook trait shape ✅ 결정 (ζ-3)

**선택: 단일 trait + default impl**. `convert_to_llm`만 required (default 없음), 나머지 4개는 default impl.

```rust
#[async_trait::async_trait]
pub trait KernelHooks<C: CustomMsg>: Send + Sync {
    async fn convert_to_llm(&self, msgs: &[Committed<AgentMessage<C>>], ctx: &HookCtx) -> Vec<LlmMessage>;
    async fn transform_context(&self, transcript: &[Committed<AgentMessage<C>>], _ctx: &HookCtx) -> Vec<Committed<AgentMessage<C>>> { transcript.to_vec() }
    async fn before_tool(&self, _call: &ToolCallView<'_>, _ctx: &HookCtx<'_>) -> Option<BlockReason> { None }
    async fn after_tool(&self, _result: &ToolResult<serde_json::Value>, _ctx: &HookCtx<'_>) -> Option<ToolResultOverride> { None }
    async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool { false }
}
```

loop는 *원하는 hook만* override. 분리 trait (b)는 `Hooks` struct + Option<Arc<dyn ...>> 보일러플레이트로 폐기.

#### 5. ToolRegistry 모양 ✅ 결정 (ζ-3 base, η/θ-1 loop wrapper)

**선택: base struct (fug-kernel) + loop wrapper struct**. loop별 register 정책 차이 (chat: Safe만 / task: 다 허용)를 wrapper로 캡슐화.

```rust
// fug-kernel
pub struct ToolRegistry { tools: HashMap<String, Box<dyn ErasedTool>> }
impl ToolRegistry {
    pub fn register<T: Tool>(&mut self, tool: T) { /* 정책 검증 없음 */ }
    pub fn find(&self, name: &str) -> Option<&dyn ErasedTool>;
}

// fug-loop::chat
pub struct ChatToolRegistry { inner: ToolRegistry }
impl ChatToolRegistry {
    pub fn register<T: Tool>(&mut self, tool: T) -> Result<(), ToolRegistryError> {
        if tool.cancel_safety() != CancelSafety::Safe { return Err(...); }
        self.inner.register(tool); Ok(())
    }
}
```

generic policy (b)는 generic 폭발, typed registry (c)는 동일.

#### 6. KernelConfig 필드 구체 ✅ 결정 (ζ-3 base, ζ-5a `tool_deadline` 추가, ζ-5b `default_tool_execution` 추가)

**선택: 최소 3 필드 + `#[non_exhaustive]`**. Buffer size는 `KernelHandle::builder()` 인자로 분리 (런타임 불변). ζ-5a 진입 시 `tool_deadline` 1 필드 추가 (defensive-design 추가 9 의 tool 쪽 enforcement — C4 Tool-Stage 가 사용). ζ-5b 진입 시 `default_tool_execution` 1 필드 추가 (B5 tool_batch 의 batch plan default).

```rust
#[non_exhaustive]
pub struct KernelConfig {
    pub llm_deadline: Duration,                    // 추가 9
    pub hook_deadline: Duration,                    // 추가 8 (단일 — per-hook 분리는 후속)
    pub permission_deadline: Option<Duration>,      // before_tool 전용 — 초과 시 막음, None = 답할 때까지
    pub cancel_grace_period: Duration,              // 추가 9
    pub tool_deadline: Duration,                    // 추가 9 (ζ-5a)
    pub default_tool_execution: ToolExecutionMode,  // ζ-5b — Sequential | Parallel
}

#[non_exhaustive]
pub struct ConfigPatch {
    pub llm_deadline: Option<Duration>,
    pub hook_deadline: Option<Duration>,
    pub cancel_grace_period: Option<Duration>,
    pub tool_deadline: Option<Duration>,            // ζ-5a 동기화
    pub tool_execution: Option<ToolExecutionMode>,  // ζ-5b 동기화
}

// ζ-5b — Sequential | Parallel 2 종. #[non_exhaustive] 부착 안 함 (2 종 외 도입은
// 큰 디자인 변경, exhaustive match 강제가 더 안전. ShutdownKind 정합).
pub enum ToolExecutionMode {
    Sequential,
    Parallel,
}
```

`max_retry_delay` 는 floor 3 책임이라 제외. *per-tool execution plan override* 는 η-1 chat loop 책임 (registry 메타데이터 또는 per-call ConfigPatch).

**naming 결정**: `ConfigPatch` (← 초안 `ConfigDelta` 에서 변경). *delta* 는 "기준과의 차이" (additive) 뉘앙스가 강해 본 케이스 (`Some(v)` = *그 값으로 set*, replace 의미) 와 어긋남. HTTP PATCH / JSON Patch RFC 6902 의 *partial update* 의미인 `Patch` 가 정확. ζ-3 구현 진입 직전 정정.

#### 7. Clock trait 시그니처 ✅ 결정 (ζ-3)

**선택: `now()` only**. sleep/timeout은 `tokio::time::timeout` 직접 사용. 테스트는 `tokio::test(start_paused = true)` + `tokio::time::advance()`로 시간 mock.

```rust
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}
```

`Clock::sleep` 추가는 *tokio 표준 미사용 + 추상화 비용 ↑*로 폐기.

#### 8. EventStream 추상 ✅ 결정 (ζ-4)

**선택: `async_stream::stream!` + `BoxStream<'a, StageItem<C>>` 표준**. 별도 wrapper 폐기.

```rust
pub fn turn_stage_xx<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    Box::pin(stream! {
        yield StageItem::Event(...);
        let x = something.await;
        yield StageItem::Stop(Stop::...);
    })
}
```

`async-stream`, `futures` crate workspace.dependencies에 추가 (ζ-4 진입 시).

#### 9. boundary task helper

`BoundaryTask` 또는 `UnboundedBoundary`, `BoundedBoundary` 등 기본 구현 자리를 어디에 둘지.

결정: MVP는 (a) 문서 권장만. 추후 외부 helper 호출자가 *실제로 등장* 시점에 (b) `fug-kernel` 내부 infra 또는 첫 외부 호출자 adapter crate 안 흡수. 두 번째 호출자 발견 시 micro-crate 추출.

> 구 옵션 "fug-harness 에 helper utility" 는 폐기됨 (FUG-38). `concept/00-glossary.md` *loop* entry 의 "공유 패턴의 자리" 단락 참조.

#### 10. error context 추적 ⏳ defer (ζ-5c에서 필요 시 결정)

**현재 선택: `Stop::StreamError { msg: String }`만 유지**.

ζ-5c (KernelActor main loop + Run-Stage 구현) 진행 중 *실 디버깅에서 context 부족이 체감*되면 그때 `ErrorContext` 추가:

```rust
struct ErrorContext {
    stage: StageName,
    hook: Option<HookName>,
    tool_call_id: Option<ToolCallId>,
    timestamp: Instant,
}
// Stop::StreamError { msg, context: ErrorContext }
```

`Stop`이 `#[non_exhaustive]`라 후속 추가 nondisruptive. 로깅(tracing span)으로 충분한 케이스도 많으므로 *premature 추가는 피함*.

ζ-5c 진행 시: *체감 안 됨* — Stop::StreamError 의 msg 만으로 통합 회귀 16 시나리오 디버깅 충분. ErrorContext 도입 결정 *유지 deferred* (η-1 chat loop 의 실 UX 디버깅에서 재고).

> **η-app 머지 반영 (FUG-33 → FUG-40, 2026-05-23)**: η-app (`fug-chat-cli`) 가 *첫 실 UX 자리* — 머지 완료 (PR #38, commit `88df468`). 본 자리의 재평가 트리거 도달 — 단 *수동 검증* (실 Anthropic API + 사용자 시점) 결과 미반영. fug-chat-cli 의 `crates/fug-chat-cli/src/error.rs::AppError` (Io / Config 2 variant) 는 *Application layer* — kernel `Stop` 과 *별 layer*. 재평가 대상은 *kernel Stop variant* 자리만. 결정 절차: (1) 수동 검증 결과 수집 → (2) Stop msg 만으로 부족한 시나리오 식별 → (3) 옵션 A/B/C 결정. 자세히는 FUG-20.

#### 11. mid-run injection mailbox ✅ 결정 (ζ-5d, FUG-18)

**선택**: `state.steering_queue` / `state.follow_up_queue` 의 타입을 `Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>` 로 진화. `KernelActor` 가 *같은 Arc* 를 lock + push (idle dispatch + mid-run dispatch), B9 / A3 가 lock + drain. single-producer (actor) + single-consumer (stage) 라 contention 0.

**적용 범위**:
- `Steer`: mid-run push → 다음 turn 의 B9 가 drain → state.pending → 그 다음 turn 의 B1 commit.
- `FollowUp`: mid-run push → 현 run 의 Soft Stop 후 A3 inline 이 drain → state.pending → A2 재진입.
- `UpdateConfig`: *현 run 종료 후 idle dispatch 에서 적용* — turn-boundary 적용은 *deferred 잔여* (KernelConfig 자체의 Arc<Mutex> 진화는 hot path lock 비용 우려, η-1 진입 시 재평가).
- `Start` / `Resume` mid-run: *drop 유지* (single-flight per actor, loop typestate 책임).

**deferred 잔여**:
- mid-run `UpdateConfig` 의 *진정 turn-boundary 적용* — 현재 *다음 run 진입 시 적용* (idle dispatch 통해). hot path lock 비용 트레이드오프로 η-1 chat loop 의 *실 UX 요구* 시 재평가.

**문서화 위치**:
- `docs/history/zeta-5d-mid-run-mailbox.md` (본 task 기획).
- `docs/concept/04-stages.md § B9` (mailbox 타입 명시).
- `crates/fug-kernel/src/state.rs` (`RunState` 필드 doc).
- `crates/fug-kernel/src/actor.rs::run_pipeline_with_mid_run_shutdown` (mid-run dispatch doc).

### 미해결 16건 분류

#### 부분 해결 (10건) — 추가 6개로 부분 완화
- TOCTOU race (#1.1) ✓
- 종료 인지 지연 (#1.2) ✓
- commits drain 누락 (#2.2) 부분 (warning)
- Hook 무한 대기 (#3.2) 부분
- Steer+Abort 순서 (#4.1) 부분
- Shutdown 큐 모호 (#4.2) ✓
- commits 막힘 hang (#5.1) ✓ (boundary task)
- commands 가득 abort (#5.2) ✓
- JoinHandle 누락 (#6.1) 부분
- 구독 0명 유실 (#9.3) ✓

#### 완전 미해결 (16건) — 대부분 floor 2~5

##### 본질적으로 런타임 영역
- broadcast lagging 미복구 — application UI 책임 (loop 사용 application 의 UI 안에서 복구)
- Hook 순환 deadlock — task 토폴로지 디자인
- Hook panic surfacing — `JoinError` 핸들링 정책
- UpdateConfig 시점 — 의미론 문서
- broadcast 폭증 — 채널 버퍼 튜닝
- Drop 순서 — Rust 일반
- partial retain — UI 렌더링
- 결과 추출 실패 — loop 도메인
- LLM client race — 외부 자원

##### 추가 작업으로 부분 강제 가능
- Resume 분기 (#7.1) — 마지막 메시지 phantom type 가능, 비용 vs 가치 판단
- cancel-unsafe partial (#8.2) — `Tool::cancel_safety()` runtime check가 *등록*은 막지만 *부수효과* 보장 못 함
- Sub-agent isolation (#8.3) — kernel API의 sub-spawn 패턴 명시 필요
- Custom C mismatch (#9.2) — 직렬화 버전 태그

##### Floor 3~5 책임
- 메모리 누수 #9.1 — compaction (floor 3)
- LLM 비용 트래킹 — (floor 5)
- retry / circuit breaker — (floor 3)

### Floor 1에서 더 다룰 수 있는 미해결 (~3건)

비용 대비 가치 검토할 만한 것:
1. **Resume 분기 typestate** — chat loop의 흔한 사고 막음. 작은 추가.
2. **Hook panic surfacing** — `JoinError`를 `RunOutcome::KernelPanic { message }` variant로. loop가 좀비 상태 회피.
3. **Sub-agent isolation 패턴 명시** — 도구 응용이지만 권장 구조 문서화.

## 결정 이유 (Rationale)

### 왜 미세 결정을 ζ로 이월

디자인 단계에서 *모든 디테일*까지 잠그면:
- 시간 과다 소모
- 코드 작성 중 발견되는 자연스러운 trade-off 무시
- 추상도 높은 결정의 *낭비* (구현 안 해보면 모르는 디테일)

이월된 10개는 *invariant나 architecture를 흔들지 않음*. 코드 작성 중 자연스럽게 결정되는 미세 조정.

### 왜 미해결 16건 중 13건이 floor 2~5

floor 1의 *책임 경계*가 명확해야 함. floor 1이 *모든 것을 다루지 않음*이 사용자 목표.

floor 1이 다 다루려고 하면:
- 코드 무거워짐 (pi의 harness 같은 모양)
- loop별 차이를 강요 (chat에 task용 메모리 정책 강요)
- 사용자가 *원하지 않는 동작* (자동 retry로 LLM 비용 폭증)

→ 명시적 *non-goal*로 두고 *훅 포인트만* 노출. 상위 floor가 자유롭게 처리.

### 왜 일부는 부분 해결만

10 추가가 *모든 버그를 막진 않음*. 특히:
- 컴파일 타임 강제는 *구조*를 잡지만 *내용*은 못 잡음 (예: 도구가 cancel을 honor하는지의 *내용*)
- 일부 보장은 *loop 코드의 정확성*에 의존
- *Rust 일반 문제* (Drop 순서)는 우리가 풀 수 없음

부분 해결은 *솔직한 보장 표시*. 나머지는 테스트/문서/디자인 패턴으로.

### 왜 비용 대비 가치 검토가 필요

3개 추가 검토 (Resume typestate, hook panic surface, sub-agent 명시):
- 가치: 부분~완전 해결
- 비용: typestate boilerplate, JoinError 핸들링 코드, 문서화

ζ 단계 진입 후 *실제 loop 코드*에서 필요성 체감되는지 보고 결정. 미리 박지 않음.

## 코드 (Code)

*이 문서의 미세 결정 10개는 ζ 단계에서 결정됨. 9 (boundary helper) 와 10 (error context)만 후속 단계로 이월.*

각 미세 결정의 ζ sub-step 매핑:
- ζ-2 (fug-types): 항목 0, 1, 2, 3 ✅
- ζ-3 (fug-kernel skeleton): 항목 4, 5, 6, 7 ✅
- ζ-4 (인프라 + prototype): 항목 8 ✅
- ζ-5c (Run-Stage + KernelActor): 항목 10 ⏳ defer
- ι 단계: 항목 9 (boundary helper utility) ⏳ defer

미해결 13건 중 floor 1에서 다룰 수 있는 ~3건은 ζ 진입 후 *실제 필요* 체감 시 추가.
