# Stages (내부 stage 분해)

> kernel 내부의 ROP pipeline. 18개 stage을 3 레벨로 분해. 각 stage가 명시적 invariant 의무를 가짐.

## 개념 (Concept)

### 3 레벨 구조

```
Level A: Run (4 stage) — 한 prompt 처리
   setup → run_turn_loop → drain_follow_up → finalize
                  │
                  ▼
Level B: Turn (9 stage) — 한 LLM 호출 + 도구 batch
   inject_pending → prepare_llm_context → stream_assistant
     → classify_assistant → tool_batch → commit_tool_results
     → emit_turn_end → check_should_stop → pull_steering
                  │ (B5 안에서)
                  ▼
Level C: Tool (6 stage, per toolCall) — 개별 도구 실행
   resolve → validate → before_hook → execute → after_hook → finalize
```

### Stage 시그니처 — 레벨별 분리

세 레벨이 *역할이 다르므로 시그니처도 다름*. 단일 "stage = stream 반환" 시그니처가 *아님*.

**Turn-Stage** (Level B, 9개) — *stream-yielding*:
```rust
fn turn_stage_xx<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>>

pub enum StageItem<C: CustomMsg> {
    Event(AgentEvent<C>),
    Commit(Committed<AgentMessage<C>>),
    Stop(Stop),
}
```

각 Turn-Stage는 *event/commit을 yield하면서*, 종료 신호가 있으면 `StageItem::Stop` yield 후 자연 종료. *stream 자연 종료 = Continue*.

`StageItem`은 평탄 3-variant (ControlFlow 중첩 폐기). stream 끝의 explicit `Continue` marker 불필요.

**Run-Stage** (Level A, 4개) — *orchestration async fn* (stream 아님):
```rust
pub async fn a1_setup<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>, cmd: KernelCommand<C>) -> StageResult;
pub async fn a2_run_turn_loop<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>) -> Stop;
// A3 drain_follow_up은 함수 아닌 인라인 분기 (run_a_pipeline 안)
pub async fn a4_finalize<C>(state: &mut RunState<C>, ctx: &StageCtx<'_, C>, stop: Stop) -> RunOutcome<C>;

pub type StageResult = Result<(), Stop>;
// Ok(())  → 다음 stage로
// Err(Stop) → 종료 신호 (Hard/Soft는 is_hard()로 분기)
```

Run-Stage는 *이벤트 0*. orchestration 함수로 Turn-Stage들을 *`?` operator로 ROP 합성*. `Err`은 *실패가 아닌 종료 신호* — ROP의 secondary track.

**Tool-Stage** (Level C, 6개) — *plain async helper* (Turn-Stage B5 내부):
```rust
// Tool-Stage는 stream 반환 안 함. B5 tool_batch의 stream!{} 안에서 호출됨.
pub async fn process_tool_call<C: CustomMsg>(
    call: UnvalidatedCall,
    call_id: ToolCallId,
    ctx: &ProcessToolCtx<'_, C>,
) -> ToolResult<serde_json::Value>;  // ToolError → ToolResult(is_error=true) 내부 변환

// ProcessToolCtx 는 batch 단위로 한 번 조립 후 toolCall 마다 재사용 (StageCtx 와 동일 패턴).
pub struct ProcessToolCtx<'a, C: CustomMsg> {
    pub registry: &'a ToolRegistry,
    pub hooks: &'a dyn KernelHooks<C>,
    pub config: &'a KernelConfig,
    pub cancel: &'a CancellationToken,
}
```

Tool-Stage 는 typestate chain `UnvalidatedCall → ValidatedCall<Value> → PermittedCall<Value>` 을 거친다 — fug-kernel pipeline 이 erased 경로라 `A = serde_json::Value` *단일 instantiation*. typed 경로 진입점은 현 시점 부재 (필요 시 별 메서드 추가). *Stop을 발사하지 않음*. 실패는 *ToolResult(is_error=true)* 로 데이터화 (errors-as-data, I6). ToolStart/ToolEnd 이벤트는 *B5의 stream!{}*가 emit.

### ROP 합성 (Turn-Stage)

Turn-Stage 9개를 `run_turn`이 `?` operator로 합성:

```rust
pub async fn run_turn<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> StageResult {
    drive_stage(inject_pending(state, ctx),       &ctx.events, &ctx.commits).await?;
    drive_stage(prepare_llm_context(state, ctx),  &ctx.events, &ctx.commits).await?;
    drive_stage(stream_assistant(state, ctx),     &ctx.events, &ctx.commits).await?;
    drive_stage(classify_assistant(state, ctx),   &ctx.events, &ctx.commits).await?;
    drive_stage(tool_batch(state, ctx),           &ctx.events, &ctx.commits).await?;
    drive_stage(commit_tool_results(state, ctx),  &ctx.events, &ctx.commits).await?;
    drive_stage(emit_turn_end(state, ctx),        &ctx.events, &ctx.commits).await?;
    drive_stage(check_should_stop(state, ctx),    &ctx.events, &ctx.commits).await?;
    drive_stage(pull_steering(state, ctx),        &ctx.events, &ctx.commits).await?;
    Ok(())
}

async fn drive_stage<'a, C: CustomMsg>(
    mut stream: BoxStream<'a, StageItem<C>>,
    events: &broadcast::Sender<AgentEvent<C>>,
    commits: &mpsc::Sender<Committed<AgentMessage<C>>>,
) -> StageResult {
    while let Some(item) = stream.next().await {
        match item {
            StageItem::Event(e) => { let _ = events.send(e); }
            StageItem::Commit(c) => commits.send(c).await.expect("commits receiver dropped"),
            StageItem::Stop(s) => return Err(s),
        }
    }
    Ok(())  // stream 자연 종료 = Continue
}
```

### Level A: Run-Stage (4개, orchestration)

Run-Stage는 *stream 반환 안 함*. plain async fn으로 Turn-Stage들을 합성.

ζ-5c 박힘 — A1/A2/A4 + A3 inline + `run_a_pipeline` orchestrator + `KernelActor` main loop.

#### A1. setup
- **시그니처**: `pub async fn setup<'a, C: CustomMsg>(state, ctx, cmd) -> StageResult`
- **역할**: `KernelCommand::Start { prompts }` 또는 `Resume` 받아 RunState 초기화. *AgentStart event* emit (Start/Resume 둘 다, cmd 분기 *전*).
- **강제 invariant**: I2 (입력이 typed Committed). I7 (Resume의 last가 user|toolResult 아니면 Err(Stop::InvalidResume)).
- **동작**:
  - `Start { prompts }` → `state.pending = prompts`. 다른 필드 *보존* (디자인 결정 8.5 — 2 회 연속 Start 시 prior transcript 가 context).
  - `Resume` → `state.transcript.last()` 가 User / ToolResult 면 Ok, 아니면 Err(InvalidResume).
  - 다른 KernelCommand variant → `unreachable!()` (KernelActor 가 Start/Resume 만 dispatch).
- **반환**: `Ok(())` | `Err(Stop::InvalidResume)` | `Err(Stop::ExternalAbort)` (진입 직후 cancel polling).

#### A2. run_turn_loop
- **시그니처**: `pub async fn run_turn_loop<'a, C: CustomMsg>(state, ctx) -> Stop`
- **역할**: `run_turn` (Turn-Stage 9개 ROP 합성)을 *loop으로 반복*. 매 iteration 진입 시 *TurnStart event emit + turn_idx 증가*. 어느 turn에서 Stop yield하면 그 Stop 반환.
- **강제 invariant**: I7 (Stop을 정확히 enum으로 전달). A2 는 Hard/Soft 미분류 — 분류는 A3 책임.
- **cancel**: *위임* — A2 자체 cancel branch 0. run_turn 내부 stage 가 cancel polling (디자인 결정 3, ζ-5c).
- **반환**: `Stop(reason)` — 항상 종료.

```rust
pub async fn run_turn_loop<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> Stop {
    loop {
        state.turn_idx += 1;
        let _ = ctx.events.send(AgentEvent::TurnStart { turn_idx: state.turn_idx });
        match run_turn(state, ctx).await {
            Ok(()) => continue,        // 정상 turn 끝, 다음 turn
            Err(stop) => return stop,
        }
    }
}
```

#### A3. drain_follow_up
- **형태**: *함수 아닌 `run_a_pipeline` 안의 인라인 분기*. 별도 stage fn 없음.
- **역할**: A2가 반환한 Stop이 Soft면 follow-up 큐 확인. 있으면 A2 재진입.
- **강제 invariant**: I5 (자연 종료 직전만), Hard/Soft 분기.
- **분기**:
  - Hard stop 또는 큐 비어있음 → A4로 진행
  - Soft + 큐 있음 → 큐에서 1개 pop, pending에 push, A2 재진입

```rust
// run_a_pipeline 안에서:
let final_stop = loop {
    let stop = run_turn_loop(state, ctx).await;
    if stop.is_hard() || state.follow_up_queue.is_empty() {
        break stop;
    }
    let msg = state.follow_up_queue.pop_front().unwrap();
    state.pending.push(msg);
};
```

#### A4. finalize
- **시그니처**: `pub async fn finalize<'a, C: CustomMsg>(state, ctx, stop) -> RunOutcome<C>`
- **역할**: `RunOutcome { stop_reason: stop, final_messages: state.transcript.clone() }` 값 반환 + *AgentEnd event* emit. outcomes mpsc submit 은 **KernelActor 책임** (본 함수는 값 반환만).
- **강제 invariant**: I6/I7 (outcome.stop_reason 정확). 추가 7 (non-blocking submit — KernelActor 의 `outcomes_tx.send(outcome).await`).
- **cancel**: cancel 시점에도 outcome 생성 진행 (디자인 결정 14, ζ-5c — loop 가 *왜 종료됐는지* 알 권리).
- **반환**: `RunOutcome<C>`.

#### `run_a_pipeline` orchestrator (ζ-5c)
- **시그니처**: `pub async fn run_a_pipeline<'a, C: CustomMsg>(state, ctx, cmd) -> RunOutcome<C>`
- **역할**: A1 → loop(A2 + A3 inline) → A4 의 *3 단계 직선 합성*. A1 Err 시 A4 직행.

#### `KernelActor` main loop (ζ-5c)
- **위치**: `fug_kernel::actor::KernelActor<C, H, L, K>`.
- **`run(self)` 흐름**: (1) `ready_signal_rx.await` (런타임 barrier 디자인 결정 6) → (2) `tokio::select!` (cancel branch + commands_rx.recv()) → (3) 명령 dispatch — Start/Resume → run_a_pipeline + outcome 송신, idle Steer/FollowUp → state queue push, UpdateConfig → apply_patch, Shutdown → ack + 종료.
- **mid-run 처리**: pipeline 실행 중 *Shutdown::Immediate 만* select! 에서 처리 (ack 즉시 + cancel.cancel()). 다른 명령 (Steer/FollowUp/UpdateConfig/Start/Resume) → *drop* (디자인 결정 5, deferred to 후속 task).

### Level B: Turn-Stage (9개, stream-yielding)

각 Turn-Stage는 `BoxStream<'a, StageItem<C>>` 반환. events/commits를 yield하며, 종료 시 `StageItem::Stop` yield 또는 자연 종료 (= Continue).

#### B1. inject_pending
- **역할**: pending msg를 transcript에 commit + message events emit.
- **강제 invariant**: I2 (Committed typestate), I4 (source 순서).
- **Yield**: 각 msg마다 `Event(MessageStart)` → `Commit` (loop가 MessageEnd derive). 자연 종료 = Continue.

#### B2. prepare_llm_context
- **역할**: transformContext + convertToLlm으로 LlmRequest 생성.
- **강제 invariant**: **I8** (유일한 LlmRequest 생성 지점). 추가 8 (hook deadline). 추가 5 (abort signal 전달).
- **Yield**: 자연 종료 = Continue (hook timeout은 default로 처리, Stop yield 안 함).

#### B3. stream_assistant
- **역할**: LlmClient port로 streaming, partial → commit.
- **강제 invariant**: I2 (Partial typestate), I6 (stream stopReason 데이터화), 추가 9 (LLM deadline), 추가 1 (cancel token).
- **Yield**:
  - 시작 → `Event(MessageStart(MessageRef::Partial))`
  - 진행 → `Event(AssistantUpdate { partial preview, delta })`
  - 완료 → `Commit(committed assistant)` → 자연 종료
  - 실패 → `Stop(StreamError | StreamAborted | ExternalAbort)` + return

#### B4. classify_assistant
- **역할**: assistant 메시지에서 toolCall 추출, state 갱신.
- **강제 invariant**: I7 (toolCall 없으면 Stop(NoToolCalls) — Soft).
- **Yield**: toolCall 있음 → 자연 종료. toolCall 없음 → `Stop(NoToolCalls)`.

#### B5. tool_batch
- **역할**: toolCall들을 batch plan(seq/parallel) 결정 + preflight + execute. *각 toolCall마다 Tool-Stage `process_tool_call` 호출* (stream! 블록 내부 helper).
- **강제 invariant**:
  - I4 ordering (start = source, end = plan-dep)
  - I9 sequential contagion
  - 추가 9 (deadline + cancel grace)
  - **N3**: abort 시 즉시 Stop(ExternalAbort), commit 없음 (all-or-nothing)
- **Yield**:
  - 정상 → 각 tool마다 `Event(ToolStart, source_index)` + Tool-Stage 호출 + `Event(ToolEnd, completion_index, source_index, result)`. state에 finalized_results 누적. 자연 종료 = Continue.
  - abort → `Stop(ExternalAbort)` + return

#### B6. commit_tool_results
- **역할**: B5의 finalized_results를 source 순서 commit. terminate consensus 평가.
- **강제 invariant**: I4 (source order commit), I9 (batch consensus), I7 (consensus 시 Stop(AllToolsTerminate) — Soft).
- **Yield**:
  - 각 result마다 `Commit(toolResult)` (loop가 MessageStart/End derive)
  - consensus → `Stop(AllToolsTerminate)` + return
  - 그 외 → 자연 종료 = Continue
- **Terminate consensus 신호 source** (ζ-5b 결정): 현 시점 `evaluate_terminate_consensus` 가 *placeholder = 항상 false* — `Tool::is_terminate()` 메타데이터 또는 `ToolResult` 의 새 필드 도입은 *η-1 chat loop* 책임. ζ-5b 단계에선 *합의 평가 자리* + B6 의 *분기 인프라* 만 박힘 (실 신호 source 미박힘).

#### B7. emit_turn_end
- **역할**: turn_end 이벤트 emit.
- **강제 invariant**: 없음 (단순 marker).
- **Yield**: `Event(TurnEnd)` → 자연 종료.

#### B8. check_should_stop
- **역할**: shouldStopAfterTurn hook 호출.
- **강제 invariant**: I7 (true → Stop(StopAfterTurn) — Hard), 추가 8 (deadline), 추가 5 (abort signal).
- **Yield**: hook true → `Stop(StopAfterTurn)`. false → 자연 종료.

#### B9. pull_steering
- **역할**: steering mailbox drain. 있으면 *RunState에 pending push*, 자연 종료 (= 다음 turn B1로 자연 진입). 없으면 *자연 종료* (terminal Stop 미발사 — ζ-5b 결정).
- **강제 invariant**: I5 (turn 경계), I2 (Committed).
- **mailbox 타입** (ζ-5d): `state.steering_queue: Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>`. `KernelActor` 가 *같은 Arc* 의 lock + push (idle dispatch + mid-run dispatch), B9 가 lock + drain. single-producer + single-consumer 라 contention 0. 본 mailbox 도입으로 *진정한 mid-run Steer* 지원 — agent 진행 중 사용자 입력이 *다음 turn 의 B1 commit* 으로 자연 등장.
- **Yield**:
  - 큐 있음 → pending에 추가, 자연 종료 (= run_turn 끝 → run_turn_loop이 다음 turn 시작)
  - 큐 없음 → 자연 종료 (terminal Stop 미발사) — B9 는 *steering 큐 drain* 만 책임. *terminal Stop* (NoToolCalls / AllToolsTerminate / StopAfterTurn) 은 *상위 stage 책임* (B4 / B6 / B8). 정상 turn (toolCalls > 0 + 모두 성공 + consensus 없음 + StopAfterTurn 없음) 의 자연 다음 동작은 *다음 turn 진입* — *agent 가 도구 결과 보고 응답* 패턴.

### Level C: Tool-Stage (6개, plain helper, per toolCall)

Tool-Stage는 *stream 반환 안 함*. B5의 `stream!{}` 블록 안에서 `process_tool_call` 함수로 호출되며 typestate chain을 거침. Stop을 발사하지 않음 (실패 = ToolResult(is_error=true)).

전체 패턴 (ζ-5a 박힘):

```
UnvalidatedCall
  ─validate(&dyn ErasedTool)→  ValidatedCall<Value>
                                ─check_permission(hooks, ..)→  PermittedCall<Value>
                                                                ─execute(&dyn ErasedTool, ..)→  Value  (C4 출력)
                                                                                                  ↓
                                                                              apply_after_hook    ↓ (C5)
                                                                                                  ↓
                                                                              MaybeOverriddenResult ──┐
                                                                                                      ├─ finalize → ToolResult<Value>  (C6)
ToolError track (어느 단계 실패든)──────────────────────────────────────────────────────────────────┘
```

C2~C4 transition 메서드는 *self 소비* — 건너뛴 호출이 컴파일 거부 (I9). `<Value>` 단일 instantiation 이유는 § "Tool-Stage" 단락 참조.

#### C1. resolve
- **역할**: tool name → registry 조회.
- **반환**: `Result<&dyn ErasedTool, ToolError>` (실패는 `ToolError::NotFound { name }`).

#### C2. validate
- **역할**: raw args → typed args round-trip + 정규화 `Value`. `ErasedTool::validate_args` 위임.
- **강제 invariant**: I9 typestate (Unvalidated → Validated).
- **반환**: `Result<ValidatedCall<Value>, ToolError>` (실패는 `InvalidArgs { msg }`).

#### C3. before_hook
- **역할**: 권한 hook 호출.
- **강제 invariant**: I9 typestate (Validated → Permitted), 추가 8 (`permission_deadline` — 초과 시 막음, `None` 이면 답할 때까지 기다림), 추가 5 (cancel branch).
- **반환**: `Result<PermittedCall<Value>, ToolError>` (실패는 `Blocked { reason }` 또는 `Cancelled`).

#### C4. execute
- **역할**: 도구의 execute 메서드 호출.
- **강제 invariant**: I6 (errors-as-data), 추가 9 (`tool_deadline` + `cancel_grace_period` — grace 내 완료 시 결과 통과, 초과 시 future drop + Cancelled). cancel safety 메타데이터는 loop wrapper register 정책 (η-1) 책임.
- **반환**: `Result<serde_json::Value, ToolError>` (실패는 `Execution { msg }` / `Timeout` / `Cancelled`).

#### C5. after_hook
- **역할**: `after_tool` hook 호출 (결과 override).
- **강제 invariant**: 추가 8 (`hook_deadline`), 추가 5 (cancel branch — *override 만 포기*, preliminary 결과는 통과해 LLM 노출).
- **반환**: `MaybeOverriddenResult` (private. 실패 없음 — hook timeout / cancel 모두 default 통과).

#### C6. finalize
- **역할**: 모든 트랙 합류점. 최종 `ToolResult<serde_json::Value>` 생성.
- **강제 invariant**: I6 (ToolError 를 `is_error: true` ToolResult 로 데이터화. 6 variant 모두 구조화 JSON 으로 매핑).
- **반환**: `ToolResult<serde_json::Value>`. 절대 Stop 안 함.

### Stop 분기 (A3)

```
let stop = A2가 반환한 Stop
if stop.is_hard():
    A4 finalize (큐 무시)
else:  // Soft
    if follow_up_queue 비어있음:
        A4 finalize with stop
    else:
        A2 재진입 with new pending
```

`Stop::is_hard()`는 exhaustive match로 분류 (wildcard 금지). Hard variants: StopAfterTurn, StreamError, StreamAborted, ExternalAbort, InvalidResume. Soft variants: NoToolCalls, AllToolsTerminate.

### B5/B6 분리 이유

I4 ordering invariant 때문:
- B5: tool execute → end events emit (*completion order*)
- B6: commit (*source order*)

두 ordering이 *서로 다른 stage 경계*에 분리됨. 합치면 한 stage 안에 두 ordering 정책 섞여 모호.

### B5 abort 정책 (N3)

abort 발생 시:
- 진행 중 도구는 cancel grace 후 마무리
- 미실행 도구는 skip
- *commit은 하나도 안 함* (all-or-nothing)
- Stop(ExternalAbort) 즉시 surface

이유: transcript 정합성. partial commit이면 user/assistant까지만 있는 상태에서 일부 toolResult만 박혀 LLM 다음 호출 시 incomplete context.

## 결정 이유 (Rationale)

### 왜 18 stage로 분해

pi-agent-core는 거대한 while loop 안에 if/else 분기. *어디서 무엇이 일어나는지* 흩어짐. 테스트 어려움. invariant가 *어느 코드 줄*에서 강제되는지 추적 어려움.

stage 분해의 장점:
- 각 stage가 *명시적 책임*
- 함수 시그니처가 *invariant 의무*를 표현
- stage 단위 테스트 가능
- *순서가 한 곳에 보임* (kernel main 함수에 stage 시퀀스 직선 나열)
- invariant ↔ stage 1:1 매핑 → 위반 시 어느 stage 코드를 만져야 하는지 명확

### 왜 ROP — `Result<(), Stop>` 합성

I6 (errors-as-data) + I7 (closed termination) invariant가 ROP의 두 트랙과 정확히 정합. Turn-Stage 합성은 `Result<(), Stop>` (= `StageResult`)로 표현:
- `Ok(())` = 다음 stage로 (primary track)
- `Err(Stop)` = 종료 신호 (secondary track, *실패가 아닌 loop break*)

`?` operator로 `run_turn`이 9 Turn-Stage를 *한 줄씩 합성*. 어느 stage든 Stop yield하면 즉시 short-circuit. `ControlFlow`는 stable Rust에서 `?` 미지원이라 폐기.

### 왜 Turn-Stage만 Stream 반환 (Run/Tool은 아님)

Turn-Stage는 *진행 중* event/commit emit 필요 (특히 B3 streaming). 함수 한 번 반환으로는 부족 (progressive 표시 불가). Stream 반환:
- 효과가 시그니처에 *명시적*
- 호출자가 *순서대로* 받음
- 종료 신호가 stream item (`StageItem::Stop`)으로 자연 표현
- 자연 종료 = Continue (explicit marker 불필요)

Run-Stage는 *이벤트 0* — orchestration만. `async fn → StageResult` 또는 `async fn → Stop`이 자연.

Tool-Stage는 *Turn-Stage B5의 내부 helper*. 이벤트는 B5가 emit. typestate transition은 Result chain이 자연 (Stream 불필요).

### 왜 ToolError가 Stop이 아닌가

Stop은 *outer pipeline 종료*. 도구 하나의 실패는 outer을 끊지 *말아야 함* (다른 도구는 진행). 즉 ToolError는 *Level C 내부 트랙* — Result 타입으로 helper 함수 사이 흐름. C6에서 isError=true `ToolResult`로 합류해 outer엔 *정상 결과*로 보임.

### 왜 Hard/Soft 분류

5+2 stop reason 중 일부는 *follow-up이 override 가능*, 일부는 *즉시 finalize*. 이 차이를 type variant로 표현하면 A3의 분기가 exhaustive match로 컴파일러가 강제. is_hard() 메서드로 구분하면 빠뜨릴 위험.

## 코드 (Code)

*ζ-4 (인프라 + stream_assistant prototype) → ζ-5a (Tool-Stage 6개) → ζ-5b (Turn-Stage 나머지 8개) → ζ-5c (Run-Stage + KernelActor)에서 단계별 작성.*

예상 위치:
- `fug-kernel/src/stage/mod.rs` — `StageItem`, `StageResult`, `drive_stage`, 표준 패턴 문서
- `fug-kernel/src/stage/run/` — Run-Stage 4개 (A1, A2, A4) + `run_a_pipeline` (A3 inline 분기 포함)
- `fug-kernel/src/stage/turn/` — Turn-Stage 9개 (B1~B9)
- `fug-kernel/src/stage/tool/` — Tool-Stage 6개 helper (C1~C6) + `process_tool_call`
- `fug-kernel/src/actor.rs` — KernelActor `tokio::select!` main loop
