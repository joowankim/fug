# Invariant (불변식)

> 9 invariant — 시스템이 어떤 시점에도 보장하는 조건. 6개는 kernel 책임, 3개는 loop 정책.

## 개념 (Concept)

### 책임 분배

| # | 이름 | 책임 |
|---|---|---|
| I1 | single-flight | **loop** |
| I2 | commit-by-event | **kernel** |
| ~~I3~~ | ~~two-phase shutdown~~ | **loop** (폐기, explicit shutdown으로 대체) |
| I4 | batch ordering | **kernel** |
| I5 | turn-boundary injection | **loop** |
| I6 | errors-as-data | **kernel** |
| I7 | closed termination | **kernel** |
| I8 | LLM boundary | **kernel** |
| I9 | validated execution | **kernel** |
| + | cancel safety | **tool (메타데이터) + kernel (grace period + tool_deadline 처리) + application (정책 결정, `Behavior::before_tool` slot)** |

→ kernel: 6 invariant 강제. loop: 3 invariant 정책 결정.

### I1. Single-flight

> 한 agent는 동시에 최대 1개의 run만 가진다.

두 번째 prompt는 거부. loop가 typestate `RunToken`으로 강제 — `Start` 명령이 토큰을 소비, 토큰 살아있는 동안 또 다른 `Start` *컴파일 에러*.

### I2. Commit-by-event

> transcript는 `message_end` 이벤트로만 갱신된다. streaming partial은 transcript에 진입 불가.

`Partial<M>` ≠ `Committed<M>` 별도 타입. `transcript.append()`는 `Committed<M>`만 받음. `Partial<M>` 넘기면 컴파일 에러.

### I3. (폐기) Two-phase shutdown

pi의 `agent_end` 후 awaited listener까지 idle 도달. Rust엔 AsyncDrop 없음 + listener 책임 명확화를 위해 **폐기**. 대체:

> loop의 explicit `shutdown()` 호출 + 각 listener는 자기 `JoinHandle` 소유.

### I4. Batch ordering

> 한 도구 batch는 plan(sequential | parallel)에 따라 세 ordering 채널을 일관되게 만든다.

- `tool_start` 이벤트: 항상 source 순서 (preflight가 sequential)
- `tool_end` 이벤트: parallel일 땐 *완료 순서*, sequential일 땐 source 순서
- toolResult `commit`: 항상 source 순서

stage 경계로 강제 (B5 = end events emit, B6 = commit).

### I5. Turn-boundary injection

> 외부에서 주입되는 메시지(steering, follow-up)는 turn 경계에서만 들어간다. mid-stream/mid-tool 주입 없음.

steering > follow-up 우선순위. preemption이 필요하면 abort + enqueue 조합 (별도 메커니즘).

> ζ-5d (FUG-18) 박힘: `state.{steering_queue, follow_up_queue}` 의 `Arc<Mutex<VecDeque>>`
> mailbox 진화 — `KernelActor` 의 mid-run dispatch 가 lock + push, B9 / A3 가
> lock + drain. *진정 mid-run injection* 지원 (이전 ζ-5c 시점은 drop).

### I6. Errors-as-data

> 모든 실패 — stream, tool, hook, abort — 는 이벤트 스트림 안의 stop reason 또는 error tool result로 인코딩된다. 예외가 루프 경계를 넘지 않는다.

- LLM stream의 `stopReason` ("error", "aborted") → `Stop::StreamError` 또는 `Stop::StreamAborted` (둘 다 Hard)
- 도구 throw → catch → isError=true ToolResult
- hook timeout → default decision

`run` 함수는 `Result` 안 반환. `RunOutcome.stop_reason`에 enum case로.

### I7. Closed termination

> 루프는 8개 종료 경로 외엔 멈추지 않는다. 각 경로는 distinct `Stop` variant.

`Stop`은 *평탄 enum* (중첩 enum 아님). Hard/Soft는 *분류 라벨*이지 enum 계층 아님. 분류는 `Stop::is_hard()` exhaustive match 메서드.

```
// 평탄 enum — 모든 variant가 같은 레벨
enum Stop:
  // [Hard 분류] — is_hard() = true. 즉시 finalize, 큐 무시.
  StopAfterTurn
  StreamError { msg }
  StreamAborted
  ExternalAbort
  InvalidResume   // 빈 transcript / 손상된 jsonl — 진짜 invalid
  ResumeIdle      // 마지막=Assistant — 대화 자연 종료 후 재개 (FUG-95). silent.

  // [Soft 분류] — is_hard() = false. follow-up 큐가 override 가능.
  NoToolCalls
  AllToolsTerminate
```

`is_hard()`는 *exhaustive match*로 작성 (wildcard 금지). 새 variant 추가 시 컴파일러가 case 추가 강제.

### I8. LLM boundary

> AgentMessage → LlmMessage 변환은 LLM 호출 직전 한 곳(B2)에서만 일어난다.

`LlmContext`의 private constructor. 단일 변환 함수가 *유일한 진입점*. 다른 stage에서 LlmContext 만들기 *컴파일 에러*.

### I9. Validated execution + batch consensus terminate

> 도구는 schema-validated 인자로만 실행. 권한 체크는 검증 후. terminate는 batch 합의일 때만.

typestate chain:
```
UnvalidatedCall  →validate→  ValidatedCall<A>
                             →check_permission→  PermittedCall<A>
                                                  →execute→  ToolResult
```

`UnvalidatedCall.execute()` 메서드 *없음*. 검증/권한 건너뛰기 컴파일 에러.

### Cancel safety (추가 invariant)

> 도구는 자기 cancel safety를 *Tool trait의 메타데이터 메서드*로 선언. abort 시 kernel은 도구의 grace period (+ `KernelConfig.tool_deadline`) 만 기다림. Loop별 정책은 *application 측* (`ChatBehavior::before_tool` slot, η-2b) 자리 — registry 차원 강제 폐기 (FUG-55).

```
enum CancelSafety { Safe | Unsafe | RequiresCleanup }

trait Tool {
    fn cancel_safety(&self) -> CancelSafety { CancelSafety::Safe }  // default Safe
    // ...
}
```

loop는 자기 정책에 따라 register 시 검증:
- chat loop: Safe만 허용 → Unsafe/RequiresCleanup은 `Err` 반환
- task loop: 모두 허용 (정책 차이)

**Required practice**: chat loop의 `register()`는 *test로 exercise* (Safe accept + Unsafe reject 둘 다).

이전 안 (`SafeTool`/`UnsafeTool` marker trait)은 *얕은 컴파일 강제 + 도구 작성자 부담*이라 폐기.

## 결정 이유 (Rationale)

### 왜 9개로 압축

원래 22개 invariant 후보를 분석. 다음 정리 거쳤음:
- **A4 (pendingToolCalls 비어있음)** → A2의 따름정리, 제거
- **A2/A3 (transcript / streaming partial)** → 같은 commit 의미론, I2로 통합
- **B5 (listener registration order)** → 구현 부산물, invariant 아님
- **C1, C2, C3, C4 (errors-as-data 변종)** → I6으로 통합
- **D2 (인자 검증 3단계)** → I9의 일부
- **E1~E5 (5종 종료)** → I7의 enum case
- **G1 (JS 싱글스레드 가정)** → 런타임 가정, invariant 아님
- **F4 (continue 오버로드)** → 설계 흠집, invariant 아님

→ 22개 → 9개 (그중 1개는 폐기) + cancel safety.

### 왜 kernel 6 / loop 3 분배

invariant의 본성에 따라:
- *시스템이 어떤 use case에서도 같아야 하는 것* → kernel (I2/I4/I6/I7/I8/I9)
- *use case마다 정책이 다를 수 있는 것* → loop (I1/I3/I5)

예를 들어 I1 single-flight는 chat에선 자연이지만 task의 multi-instance supervisor는 다른 정책. 그러나 I2 commit semantics는 chat/task 둘 다 동일.

### 왜 컴파일 타임에 강제하나

런타임 검사보다 *발견 시점이 빠르고, 누락 위험이 0*. typestate가 핵심 메커니즘. 5개 invariant (I1, I2, I7, I8, I9)는 컴파일 타임 강제 가능.

런타임에 남는 invariant:
- I3 (cleanup): explicit shutdown 호출은 컴파일러가 강제 못함 (must_use는 warning)
- I4 (ordering): 의미적 ordering은 코드 의도. typestate로 ordering 채널 정도는 표현 가능
- I5 (injection timing): 정책. 런타임 boundary
- I6 (errors-as-data): 부분 컴파일 (Result 시그니처) + 부분 런타임 (panic 안 하기)

### 왜 I3을 폐기했나

pi의 two-phase shutdown은 "agent_end emit ≠ idle, awaited listener까지 끝나야 idle". 이 의미는 가치 있지만:
- Rust는 AsyncDrop 없어서 *암묵적* shutdown 안 됨
- listener 책임이 *kernel에 위탁*되는 건 책임 분산

→ **explicit `shutdown()` API + listener-owned `JoinHandle`**로 대체. loop가 명시적으로 shutdown 호출, 각 listener task의 join은 loop가 책임.

### 왜 cancel safety가 별도

cancel safety는 *invariant*라기보단 *도구 메타데이터*. 그러나 abort 정책에 직결되므로 invariant 목록에 함께 둠. abort 안전성은 *kernel* 자리 (C4 grace + `tool_deadline`) — registry 차원 강제는 FUG-55 폐기 (`ChatToolRegistry` *Safe 만* 정책 = η-1 보수 결정 정리). loop별 *application 측 정책* 은 `Behavior::before_tool` slot (η-2b) 자리.

원래 안 (marker trait)은 *모든 도구*가 `impl SafeTool` 또는 `impl UnsafeTool` 명시 강제 — 도구 작성자 부담 + 얕은 enforcement. runtime check가 *기능 동등 + 부담 낮음*.

## 코드 (Code)

*ζ-2 (fug-types) 단계에서 작성. 현재 placeholder.*

예상 구현 위치:
- `Stop` (평탄 enum + `is_hard()`) → `fug-types`
- `Partial<M>`, `Committed<M>` typestate → `fug-types`
- `UnvalidatedCall`/`ValidatedCall<A>`/`PermittedCall<A>` → `fug-kernel`
- `RunToken` → 각 loop crate
- `CancelSafety` enum + `Tool::cancel_safety()` 메서드 → `fug-types`
- 각 loop의 `ToolRegistry`는 *이름 중복 차단 만* — cancel safety 정책은 *application 측 `Behavior::before_tool` slot* (η-2b) 자리 (FUG-55 — registry 차원 강제 폐기)
