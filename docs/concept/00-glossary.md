# 용어 (Glossary)

> 디자인 문서 전반에서 쓰이는 도메인 용어 정의.

## 개념 (Concept)

### invariant (불변식)

프로그램의 어떤 실행 시점에도 *항상 참이어야 하는 조건*. 깨지면 버그. 함수 하나의 입출력을 넘어 *시스템 전체가 어떤 상태에선 절대 안 되는가*를 표현한다. 예: "한 Agent는 동시에 최대 1개의 run을 가진다".

### typestate

타입에 *상태*를 인코딩해서 잘못된 상태 전이를 *컴파일 타임에 막는* 패턴. 각 상태가 별도 타입이고, 상태 전이는 self를 소비하는 메서드. 예: `Partial<M>` → `Committed<M>` 변환은 `commit()` 메서드가 self를 소비하고 새 타입 반환. partial을 transcript에 push하는 코드가 *애초에 컴파일 안 됨*.

### marker trait

메서드 *없는* trait. *type-level 속성 단언* — "이 타입은 이런 성질을 가진다". 상태 전이 없음. typestate와 다름 (typestate는 *전이 메서드* 가짐). Rust 표준 예: `Send`, `Sync`, `Copy`, `Unpin`. 우리 디자인 검토 중 `SafeTool`/`UnsafeTool` marker는 *얕은 enforcement*라 폐기 → runtime check 메서드로 전환.

### shallow / deep compile-time enforcement (얕은 / 깊은 컴파일 강제)

typestate 또는 type 제약의 *enforcement 지점 수*에 따른 분류.
- **깊은**: 제약이 *코드 전반*에서 의미. 타입이 흐르는 모든 함수가 enforcement 지점. runtime check로 옮기면 *수십 곳* 변경 필요. typestate 가치 ↑↑.
- **얕은**: 제약이 *1~2 곳* (registry 시점, API surface 한 곳)에 한정. runtime check가 *동등 효과*. typestate 비용 대비 가치 낮음.

비유: 깊은 = 군부대 출입증 (어디 가든 검사) / 얕은 = 영화관 입장권 (매표소 한 번만 검사).

결정 규칙: 깊으면 typestate, 얕으면 runtime check (단 비용이 매우 작으면 typestate도 OK).

### compile-time enforcement (컴파일 타임 강제)

규칙을 타입 시스템으로 표현해, 규칙 위반 코드가 *컴파일조차 안 되게* 하는 것. 런타임 검사 (assert, validate)와 대비. 발견 시점이 빌드, 누락 위험 0, 시그니처가 곧 규칙. "make invalid states unrepresentable" idiom.

### port / adapter (포트 / 어댑터)

Hexagonal Architecture의 어휘.
- **Port**: trait/인터페이스. 외부에 *필요한 것*의 모양만 정의. 콘센트 모양 비유.
- **Adapter**: port의 구체 구현. 실제 외부 시스템과 연결. 콘센트에 꽂는 플러그.

kernel은 port만 알고, 어떤 adapter가 꽂혔는지 모름. 예: `LlmClient` (port) ↔ `AnthropicAdapter`, `OpenAiAdapter`, `MockLlm` 등 (adapter).

**OS의 device driver와 정확히 대응되는 자리**가 이 *adapter*. 하드웨어 인터페이스를 사용해 OS가 요구하는 port spec을 구현하는 것이 OS driver라면, fug에선 외부 서비스/자원 (Anthropic API, 파일시스템, 도구 실행 환경)을 사용해 kernel이 요구하는 port trait (`LlmClient`/`Tool`/`KernelHooks`/`Clock`)를 구현하는 것이 adapter. 즉 **"OS driver" 단어를 fug에서 찾는다면 adapter가 답**. fug가 자체적으로 사용하는 `loop` 용어는 다른 layer — 아래 `loop` entry 참조.

### ROP (Railway-Oriented Programming)

데이터 흐름이 *두 트랙*(성공 / 실패) 중 하나로 흐른다는 패러다임. 트랙 사이 분기는 *결합자(combinator)*로 합성. 명령형 try/catch나 if/else로 흩어지지 않음. 우리 디자인: Continue 트랙(state가 stage들을 통과) / Stop 트랙(`Stop` enum의 한 variant).

### actor / mailbox (액터 / 우편함)

actor 모델의 어휘.
- **Actor**: 한 단위의 일을 *직렬로* 처리하는 주체. 자기 상태를 *혼자* 소유.
- **Mailbox**: actor에게 들어오는 메시지의 *큐*. 보통 mpsc 채널.

외부와의 유일한 통신 수단은 메시지를 mailbox에 넣는 것. *상태를 직접 만지지 못함*. race condition 없음 (락 불필요).

### `Mailbox<C>` (타입 alias)

generic mailbox 개념과 구분되는 fug-kernel 의 *구체 타입*:

```rust
type Mailbox<C> = Arc<Mutex<VecDeque<Committed<AgentMessage<C>>>>>;
```

ζ-5d (FUG-18) 박힘. `RunState.{steering_queue, follow_up_queue}` 가 이 alias 사용. KernelActor 의 mid-run dispatch (single producer = lock + push) ↔ B9·A3 (single consumer = lock + drain) 의 turn-boundary injection 큐.

generic actor mailbox 와 구분: 후자는 mpsc 채널 (commands), 전자는 *turn 경계 buffer* (Arc/Mutex/VecDeque, run 단위 lifetime).

### event routing (이벤트 라우팅)

actor에서 *나오는* 데이터를 누가 어떻게 받느냐의 결정. 같은 종류의 데이터라도 *어떤 보장이 필요하냐*에 따라 채널 모양이 달라짐.

### lossless / lossy (무손실 / 손실)

채널의 보장.
- **lossless**: producer가 보낸 메시지가 *모두* consumer에 도달. 비유: 등기우편. 우리는 mpsc로 구현. 비용: producer를 막을 수 있음 (backpressure).
- **lossy**: 잃을 수 있음. 비유: 게시판 공지. 우리는 broadcast로 구현. 비용 0 (절대 안 막힘).

잃으면 정합성 깨지는 데이터(commits, outcomes)는 lossless, UI 진행 표시 같은 건 lossy.

### backpressure (배압)

빠른 producer가 느린 consumer 때문에 *자동으로 속도를 줄이거나 막히는* 현상. 원래 유체역학 용어. lossless 채널의 본질적 비용. 무제한 버퍼링이나 drop의 대안.

### transcript (전사록)

대화 기록. user/assistant/toolResult 메시지가 시간순으로 쌓인 시퀀스. **LLM의 "context"의 실체이자 agent의 메모리**. transcript의 일부는 LLM에 보내지지만, UI 알림 같은 *transcript에는 있지만 LLM은 못 보는 메시지*도 있음 — 이게 `AgentMessage<C>` vs `LlmMessage` 분리의 이유.

### token usage (토큰 사용량)

provider가 매 turn 보고하는 *input/output tokens* 자체. fug에서는 `fug_types::Usage { input_tokens: u32, output_tokens: u32 }`로 표현되고, kernel은 `TokenUsageState`에 *마지막 turn 값*만 보유 (`last_input_tokens` / `last_output_tokens`). Anthropic API의 `input_tokens`는 매 turn 전체 transcript를 다시 보낸 결과의 누적 크기 — 즉 *마지막 turn의 input_tokens = 현재 context 사용량* 자체다.

*전체 누적 합*은 kernel이 보유하지 않는다 — ground-truth § 3 *책임 밖: LLM 비용 트래킹*에 따라, 누적이 필요한 driver는 events를 구독해서 자기 쪽에서 합을 쌓는다.

*context budget* (FUG-64에서 후속 합류)과 구분: *token usage*는 *현재 사용량*, *context budget*은 *허용 cap*. 본 entry는 추적 표면만 다루고, dynamic cap 정책은 별 자리.

### event-sourced (이벤트 소싱)

상태를 "어떤 변수에 저장된 값"이 아닌 *발생한 이벤트들의 시퀀스를 순서대로 적용한 결과*로 표현. `state = fold(initial, events)`. 우리: transcript는 `message_end` 이벤트로만 갱신.

### ordering invariant (순서 불변식)

이벤트/메시지/연산의 *순서 관계*에 관한 invariant. 예: "tool_execution_start는 항상 source 순서로 emit. tool_execution_end는 parallel 모드에서 completion 순서". 한 batch 안에 세 가지 ordering이 공존할 수 있음.

### stage

우리 디자인 개념. ROP pipeline의 *한 단위 작업*. Continue/Stop을 결정하는 한 step. 함수 시그니처가 그 단위의 *책임*과 *invariant 의무*를 표현. 거대한 imperative loop를 stage들의 직선 시퀀스로 평탄화.

### Stream (스트림)

Rust 표준 async 개념. *Iterator의 async 버전*. 항목이 *비동기로* 하나씩 나오는 시퀀스. `Future`는 한 번의 await → 한 개 결과, `Stream`은 반복 next.await → 여러 개 결과. 우리 stage가 `impl Stream<Item = StageItem>` 반환.

### boundary task (경계 task)

producer와 *느린 외부 자원* 사이에 끼우는 별도 task. producer가 외부 지연에 직접 묶이지 않게 *완충*. 예: kernel이 commits를 boundary task에 빠르게 넘기면, boundary가 자기 페이스로 디스크에 씀. floor 1을 *latency-transparent*로 만드는 핵심.

### preemption / cancellation (선점 / 취소)

- **preemption**: 진행 중인 작업을 *외부 신호로 즉시* 멈추는 능력. mid-tool에서도 가능.
- **cancellation**: 협력적 취소 신호. 도구가 abort signal을 *honor*해야 효력. `CancellationToken`으로 구현.

우리는 turn-boundary injection이 default, abort+enqueue 조합으로 preemption도 제공.

### single-flight (단일 비행)

한 agent가 동시에 *최대 1개*의 run을 가짐. 두 번째 prompt는 거부. loop가 typestate `RunToken`으로 컴파일 타임 강제.

### partial / committed

- **`Partial<M>`**: streaming 중인 부분 메시지. transcript 진입 *불가* (별도 타입).
- **`Committed<M>`**: stream 완료 후 commit된 메시지. transcript에 들어갈 수 있음.

`partial.commit()` 메서드가 self 소비하고 `Committed<M>` 반환.

### session / SessionId

외부 사용자 application 이 식별하는 *한 chat 대화의 영속화 단위*. `SessionId(String)`
newtype, 형태는 fug-types 안. jsonl persister 가 `<dir>/<session_id>.jsonl` 파일
경로 자리에 사용.

η-2c (FUG-31) 진입. multi-session 관리 (list / delete / rename / acquire-lock)
는 *Application layer 책임* (이 entry 다음의 `application` 의 *persistence
orchestration* 항목). path traversal 방지는 *persister adapter 측 sanitize*
(예: `JsonlPersister` 의 `session_path` 가 `..` / `/` / `\` / 빈 문자열 거부).

### Persister

세션 영속화 *port trait* (η-2c, FUG-31) — `fug-kernel/src/persister.rs`. 2 method
(`save` / `load_session`). `LlmClient` / `Tool` / `KernelHooks` / `Clock` 과 동등
Adapter layer port — kernel 안에 trait 만, 구체 구현은 별 crate (`fug-jsonl-persister`
등). chat-loop + task-loop 의 routing task 가 *kernel commits → save* 라우팅
(호출자). session_id 와 *함께 사용* — builder 의 `.persister(...)` + `.session_id(...)`
한 쌍.

본 trait 의 `Error` 는 *associated type* — `JsonlPersister` 는 `JsonlPersisterError`,
다른 adapter 는 자기 에러. save 실패 시 fug-kernel 의 `PersistErrorHandler` 가
호출됨 (silent drop 아님, 알림 hook).

#### Persister adapter-internal 표면 (θ-2a, FUG-34)

θ-2a 진입 시 *두 번째 호출자* (task-loop) 등장으로 다음 *port-adjacent shared
표면* 이 chat-loop crate-private 사본에서 fug-kernel 으로 흡수:

- **`CommitSaver<C>`** (`fug-kernel/src/persister.rs`) — `Persister<C>` 의
  *associated Error type* 을 `Box<dyn Error + Send + Sync>` 로 erase 하는
  type-erased trait. loop 의 routing task 가 `Arc<dyn CommitSaver<C>>` 로 보유 —
  builder typestate `P` 가 routing task / channel 까지 *깊은 generic 침투 안 함*.
  외부 사용자 직접 구현/호출 의도 없음 (loop 의 `.persister(...)` chain 이 자동 조립).
- **`PersisterCommitSaver<P, C>`** (`fug-kernel/src/persister.rs`) — `Persister<C>`
  concrete impl 을 `CommitSaver<C>` 로 어댑팅. `(persister, session_id)` 쌍 보유.
  builder 의 `.session_id(...)` 가 build 시점에 본 adapter 로 옮겨감.
- **`PersistErrorHandler`** (`fug-kernel/src/persist_error.rs`) — save 실패 시
  호출되는 알림 hook. `EprintlnHandler` default + `default_handler()` factory.
  chat-loop 는 `pub use fug_kernel::{PersistErrorHandler, EprintlnHandler}` 로
  *외부 import path 보존*.
- **`CaptureHandler`** (`fug-kernel/src/testing/persist_error.rs`) — `PersistErrorHandler`
  test fixture. 두 loop 의 통합 테스트가 공유.

chat-loop/task-loop 의 외부 표면은 *모두 보존* — fug-kernel 추출은 *internal
import 경로 변경 + EprintlnHandler 메시지 prefix 폐기 1자리* 만.

#### task-loop 의 *heavy cleanup* 강제 (θ-2a)

chat-loop 는 *optional* persistence (`.persister(...)` 호출 안 하면 `NoPersister`
default), task-loop 도 동일 default. 단 typed P 진입 시 task 는 *outcome 도달
시점에 commits 영속화 완료 강제* — `ActiveTask::outcome().await` 반환 = 이 run
의 모든 committed 메시지 `persister.save` 완료 보장 (*drain-before-outcome*
mechanism). 자세한 mechanism 은 `docs/history/theta-2a-real-llm-persistence.md`
§ 디자인 결정 § 4 참조.

### batch consensus / sequential contagion

도구 batch의 두 규칙.
- **batch consensus terminate**: 한 batch의 *모든* finalized result가 `terminate: true`일 때만 효력. 한 도구의 의지로 batch 전체를 죽일 수 없음.
- **sequential contagion**: batch에 한 도구라도 `executionMode: Sequential` 요구하면 batch *전체*가 Sequential로 강등.

### floor / layer (층 / 레이어)

시스템의 추상화 수준. 우리는 5층:
- Floor 0: 도구 구현, LLM client (외부)
- Floor 1: kernel + loop (fug)
- Floor 2: 관찰성 (외부)
- Floor 3: 자원/회복 (외부)
- Floor 4: 도메인 검증 (외부)
- Floor 5: 운영 (외부)

각 floor가 *다른 책임*. floor 1은 *invariant 강제 + 외부 격리*만:
- retry / compaction → **Floor 3** (자원/회복)
- metric / 비용 트래킹 → **Floor 5** (운영)
- 결과 검증 → **Floor 4** (도메인 검증)
- *사용자 상호작용 / UI / app orchestration* → **Application layer** (Floor 1 위 별 layer — 아래 `application` entry 참조)

### loop

fug-kernel 위에 얹는 *use case별 동작 양식 + 정책 묶음* crate. *얇은 정책 layer* — bundle 이 아닌 *adapter 선택 + policy + handle routing* 의 wrapper.

loop 의 **3가지 본질 책임**:
1. **Policy bundle** — KernelHooks 5 hook 구현 (convert_to_llm / transform_context / before_tool / after_tool / should_stop) + I1/I3/I5 invariant 정책 (single-flight `RunToken`, cleanup 강도, injection timing)
2. **Adapter selection** — LlmClient / Clock / Tool / Persistence adapter 중 *어느 구현* 을 kernel 에 꽂을지 wiring
3. **Handle consumption + routing dispatch** — `KernelHandle` 받아 commands 송신 + events/commits/outcomes 수신 → *destination 외부 layer로 forward* (Application / Adapter / Floor 2~5). 단 destination 자체는 *loop 밖*.

loop 가 *직접 안 하는* 것 (다른 layer 책임):
- 사용자 상호작용 / UI 렌더링 / slash 명령 dispatch / persistence orchestration / error UX — **Application layer** (loop 위. UI 는 Application 안. 아래 `application` entry 참조)
- Tool impl — *Adapter layer* (별 crate, `fug-bash-tool` 등; loop 아래)
- LlmClient impl — *Adapter layer* (별 crate, `fug-anthropic-adapter` 등)
- Persistence backend — *Adapter layer* (jsonl/sqlite 등)
- Compaction algorithm — *Floor 3* (loop 의 `transform_context` 는 *호출처* 만)
- External supervisor logic — *Application layer* (seogi 등 supervisor 가 task-loop 를 사용하는 application 의 한 형태)

우선 구현 2종 (basic loop):
- **chat loop** (interactive, Claude Code-like UX, single-flight per session, turn-boundary injection)
- **task loop** (autonomous, headless, seogi 같은 외부 supervisor 연동, cancellation 우선)

후속 후보 7종 (모두 *현재 kernel API로 가능*하다고 검증됨, 분류별):
- **basic** (kernel 직접 사용): Replay (recording 재생 — replay adapter 활용)
- **meta** (다른 loop / 다중 kernel composition): Eval (다중 kernel + 통계 집계), Server (multi-tenant chat), Pair (두 kernel 결합)
- **composition** (basic + 외부 trigger): Scheduled (task + cron), Webhook (task + event source)
- **wrapper** (API surface 변환): Embedded (sync function wrap)

총 9 use case 검증. basic 2개 (chat/task) 우선 — 나머지는 *그 위 / 그 옆 / 그 변형* layer.

> **재분류 검토 deferred (FUG-53)**: FUG-25 Application layer 도입 + FUG-53 *loop = lifecycle 본질* 명명 정정 후, 위 7종 대부분이 *Application 책임* (eval framework / server daemon / replay UI) 또는 *Behavior policy* (pair / debug 류) 자리로 자연 흡수 가능함이 발견. 진짜 새 loop 가 정당화되려면 *kernel 정책 / Hooks 가 근본적으로 다른 lifecycle* 이어야 함 — chat-loop + task-loop 의 *2 분기로 영구 안정* 가능성. 각 use case 진입 시점에 *자리 결정* (Application / Behavior / 새 loop), 본 entry 의 7종 분류는 *재검토 deferred*.

**공유 패턴의 자리** (FUG-38 — 구 `fug-harness` 자리 폐기 결정):

loop / adapter 가 *공통으로 필요한 helper* 의 자리를 별 utility crate (구 `fug-harness`, 구 ι-1) 로 두려 했으나, 4 후보 helper 의 자연 자리를 추적한 결과 *모을 대상이 사실상 0* — dumping ground 가 비어 있음을 발견. 각 helper 가 자기 자리에서 해결:

| Helper | 자연 자리 | 근거 |
|---|---|---|
| boundary task | `fug-kernel` 내부 infra 또는 첫 외부 호출자 adapter | latency-transparent (§ 5) 가 kernel 의 본질 책임. 외부 helper 호출자 *현재 0* |
| jsonl persister helper | `fug-jsonl-persister` (η-2c adapter) **그 안** | 첫·유일 사용자. 두 번째 호출자 발견 시 micro-crate 추출 |
| hook deadline wrapper | **이미 `fug-kernel` 안 박힘** (`KernelConfig.hook_deadline` + stages 의 timeout wrap) | "호출자가 timeout 안 거는 위험" 차단은 kernel 의 책임, 외부 위임 시 invariant 약화 |
| compaction helper | **Floor 3 외부 — fug 안 자리 자체 없음** | ground-truth § 3 의 "책임 밖" 명시. loop 의 `transform_context` hook 는 호출처만 제공 |

→ "*fug 는 loop + adapter + kernel 뿐, 별도 utility 자리 없음*" 이 자가 설명 코드 (§ 7) 의 정확한 신호.

**event/dispatch loop 와의 구분**:
- *layer 명칭의 loop* (본 entry) = fug 의 use case lifecycle (chat-loop / task-loop) — *kernel 위 별 layer*, *다양* (n loop instance), Application 이 *동시 운용* 가능
- *event loop* = 단일 task 의 실행 반복 (예: `fug` 의 chat 진입(`app::chat`) `RunLoop` struct, `tokio::runtime` 등) — *런타임 내부* 실행 모델

→ 두 용어가 *같은 단어* 지만 *다른 layer 의 다른 개념*. (FUG-52 까지의 *mode* entry 시점에는 *OS user/kernel mode 와의 의미 분리* 단락이 동일 역할 — 본 layer rename 후 자연 폐기.)

> loop entry 의 cross-reference: 위 *loop 가 직접 안 하는 것* 목록의 *Application layer* 는 이 entry 다음의 `application` entry 참조.

### application

loop 를 *사용하는 프로그램* — fug 의 *최상위 사용자 layer*. UI 는 Application 의 *한 부분* (사용자 가까운 면)이지만, *전부* 아님. *Headless application* (UI 없음 — cron 스크립트, CI bot 등) 도 가능.

**Application 의 책임**:
- **app lifecycle** — 시작, 종료, 설정 로드, 상태 관리
- **loop 조합 / 선택** — 1+ loop 사용. 단일 loop (chat 만 / task 만) 또는 *다중 loop 조합* (chat + task)
- **UI** — 사용자 입출력 표면 (CLI / TUI / GUI / web / IDE plugin / none)
- **사용자 명령 dispatch** — slash command (`/clear`, `/compact`), keyboard shortcut, CLI flag 등을 loop API 호출로 분기
- **persistence orchestration** — session 파일 읽기/쓰기, `--resume` 흐름 (Adapter layer 의 jsonl reader 호출 + loop 의 `start`/`resume` 결정)
- **error UX formatting** — `Stop::StreamError { msg }` 같은 enum 을 사용자 친화 메시지로 변환
- **auth / permission** — 멀티유저 시
- **Application-level config** — API key, 모델 선택, 사용자 설정 등

**Application 예시** (각각 *어떤 loop 조합* + *UI 형태*):

| Application | 사용 loop | UI |
|---|---|---|
| **Claude Code** | chat-loop (대화) + task-loop (`/run-test` 류 명령, 옵션) | TUI |
| **seogi** | task-loop (각 task 실행) + chat-loop (interactive setup, 옵션) | web dashboard / none |
| **IDE plugin** (VSCode 등) | chat-loop (대화 panel) + task-loop (refactor 등) | IDE panel |
| **CI bot** | task-loop (PR review) | none (headless) |
| **batch script** | task-loop (cron) | none |
| **eval framework** | eval-loop (가설 — 미정의, 메타 — 여러 chat/task 실행 집계) | dashboard / log |

**fug 가 제공하는 reference application 과 외부 application 의 구분**:
- *fug 가 제공* (선택, optional): `fug` 단일 binary — `fug chat` (interactive TUI) /
  `fug task` (1-shot headless) / `fug login` subcommand (FUG-143 통합). *reference 사용
  예시* + *즉시 사용 옵션* (`cargo install fug`, 첫 릴리즈 시점)
- *외부 사용자 application*: Claude Code / seogi / IDE plugin / 사용자 자작 — fug 의 loop crate 를 *library* 로 import 해서 자기 application 작성

→ fug 의 *핵심 책임* 은 *kernel + loop + 일부 adapter*. *Application 은 fug 가 만드는 main product 가 아님* (reference 만 ship). 진짜 application 은 외부.

`loop` 와 `application` 의 관계:
- loop = *library* (1 loop = 1 crate)
- application = *프로그램* (1 app = 1+ loop 사용)
- loop 가 변경되어도 application 은 *library 업데이트만*

> **binary 통합 note (FUG-143)**: 구 `fug-chat-cli` + `fug-task-cli` 두 reference
> binary 가 `fug` 단일 binary + subcommand (`fug chat` / `fug task` / `fug login`) 로
> 통합됐다. loop layer 의 `IdleChat` / `IdleTask` 분리는 *그대로* — *binary 진입만*
> 통합 (chat/task 는 `fug` 의 `app::{chat, task}` 모듈). 과거 history 기획 문서와
> 완료된 milestone 기록은 *그 시점 crate 명칭(fug-chat-cli/fug-task-cli)* 그대로 보존
> (driver→distro→mode→loop rename note 와 동일 정책).

### skill

Application 이 인식하는 *재사용 가능한 사용자 작성 instruction 묶음*. 1 skill = 1 디렉토리 (`<name>/SKILL.md`) — frontmatter (`name`, `description`) + markdown body. agentskills.io canonical spec 정합 (Claude Code / Pi / mirip 와 동일 형식, *1 source 다 도구 reuse* 의도).

**fug 의 자리**: skill 시스템은 *Application 책임* (loop 표면 영향 0) — `fug` 의 chat
진입(`fug chat`) 이 `/skill:<name> [args]` slash 명령으로 진입. body 가 user message 로
합성되어 *그 turn 의 prompt* 자리 (M1, instructions only).

**M1 결정 (FUG-54)** + **tool subset 자리 진입 (FUG-63)** + **permission 자리 진입 (FUG-67)** + **output cap 자리 진입 (FUG-64)**:
- *body → user message 합성* — 본 진입 자리
- *behavior 0 / progressive disclosure 0* — M1 보존
- *tools subset opt-in* (FUG-63) — frontmatter `tools:` 필드 부재 시 *default 모든 tool 허용*, 진입 시 그 skill turn 동안 *허용 set 강제* (`PolicyViolation` 즉시 차단). 책임 분리 — permission prompt 거치지 않음
- *permissions override opt-in* (FUG-67) — frontmatter `permissions:` 필드 부재 시 *config 정책만 적용* (= `PermissionPromptBehavior` 의 step 2 자리 fall-through, step 3-5 의 config / allow_list / prompt 정상 진입). 진입 시 category 별 `Allow` / `Deny` 명시 — config 보다 우선 (`UserDenied` 또는 prompt skip). **`permissions:` 부재 ≠ 자동 allow** (FUG-97 의도 확정) — skill 만 활성화하면 sensitive tool 호출 자리 prompt 가 정상 진입 (단 config 의 `auto_allow` / `--yolo` / env `FUG_PERMISSION_AUTO_ALLOW=1` 자리는 step 1 우회 적용)
- *output_limits opt-in* (FUG-64) — frontmatter `output_limits:` 필드 부재 시 *fug-tools raw truncate 만 적용*, 진입 시 그 skill turn 동안 *tool 결과 size cap + spill to file* — cap 초과 시 전체 결과를 `$TMPDIR/fug-{session_id}/{tool}-{call_id}.log` 자리에 write + LLM 측에 head/tail + marker (spill 경로 포함). spill 자체는 *behavior 측 직접 fs write* 라 `before_tool` 거치지 않음 (`[permission.write].scope` 무관)
- discovery: project `.agents/skills/<name>/` + global `~/.agents/skills/<name>/` + CLI `--skill <path>` (3 source, 우선순위 CLI > project > global)
- startup eager scan + cache (runtime hot-reload 부재)
- 호출 시점 idle → `start_with_text`, active → `follow_up_text` (η-2d Application 책임 결정 정합)

**`tools:` 필드 형식 (FUG-63)**: 2 inline 형식 지원
- `tools: read, edit` (comma-separated)
- `tools: [read, edit]` (bracket inline list)
- `tools: []` = *모든 tool 차단 강한 격리*
- multi-line YAML list (`- read`) 형식은 Future Work

**`permissions:` 필드 형식 (FUG-67)**: 2 inline 형식 지원 (`tools:` 패턴 정합)
- `permissions: bash=deny, write=allow` (comma-separated key=value)
- `permissions: [bash=deny, write=allow]` (bracket inline)
- category key = `bash` / `write` / `mcp` (`PermissionPromptBehavior` 의 분류 정합)
- value = `allow` / `deny`. 알 수 없는 action 은 silent ignore, 알 수 없는 category 는 entries 보존 (forward-compat)
- multi-line YAML / path scope value (e.g. `write: ./src`) 형식은 Future Work (FUG-67 L2 / L3)

**`output_limits:` 필드 형식 (FUG-64)**: 2 inline 형식 지원 (`tools:` / `permissions:` 패턴 정합)
- `output_limits: default=50KB, bash=200KB` (comma-separated key=value)
- `output_limits: [default=50KB, bash=200KB]` (bracket inline)
- `default` key 는 모든 tool 의 fallback cap. 다른 키는 tool name (builtin + MCP tool 동일 자리)
- byte size: `K`/`KB` (1024) / `M`/`MB` (1024²) / `B` / suffix 부재 (정수 bytes). case-insensitive
- 잘못된 byte size → silent ignore (entry 부재 = passthrough). multi-line YAML 형식은 Future Work
- 적용 자리 = `SkillOutputLimitsBehavior::after_tool` (D6 — 세 번째 sub-behavior 자리)

**후속 진화 자리** (사용 비용 발견 trigger, FUG-50 패턴):
- *progressive disclosure* — descriptions 만 system_prompt inject (Pi 패턴) — LLM 이 *필요 시* 인지
- *`read` tool* — LLM 자동 load (도구 호출 1회 추가) — 진짜 agentskills.io spec 의 핵심
- *frontmatter 확장* — `globs` / `tools:` 의 deny-list / 정규식 / multi-line YAML list 확장 / `permissions:` 의 path scope value (FUG-67 L2/L3 이후) / `output_limits:` 의 dynamic cap (FUG-66 의 `TokenUsageState` 활용)
- *ancestor scan* (git root 까지 cwd ancestor 탐색, Pi 정합)

**system_prompt 와의 구분**:
- *system_prompt* = `--system-prompt` flag / config — kernel actor 생성 시점 고정, *모든 turn 자동 포함*
- *skill body* = `/skill:<name>` 호출 자리만 — user message 자리, *호출 안 하면 LLM 무인지*

### sub-agent (서브 에이전트)

ground-truth § 1 의 *Unix fork 모델* — agent 가 *또 다른 kernel 인스턴스 spawn* + 독립 실행 + 결과 반환. **kernel API 가 아니라 `Tool` 표현** — `KernelCommand::SpawnSubAgent` 같은 variant *부재*. parent agent 입장에서는 "이 도구 호출하면 결과가 온다" 외 *내부 메커니즘 불투명*.

**`fork` = `sub-agent`** — ground-truth § 1 의 표현. 둘 다 *같은 개념의 다른 이름* (fork = OS 비유, sub-agent = 어휘 자체).

**reference 구현**: `fug-tools::subagent` (θ-2b, FUG-35; FUG-59 rename 후 sub-module — 구 `fug-subagent-tool` crate) — `SubAgentTool<C>` (`Tool` impl) + `SubAgentFactory<C>` (async trait, 매 호출 fresh `IdleTask<C>` 생성) + `SubAgentArgs` / `SubAgentResult` (LLM wire). user 가 자기 sub-agent template (LLM / tools / system_prompt) 을 *자기 struct* 로 표현 후 factory 로 등록.

**재귀 spawn 패턴**: 별 메커니즘 0 — factory 가 *자기 IdleTask 의 `TaskToolRegistry` 에 또 다른 `SubAgentTool` 등록* 으로 깊이 N 자연 표현. 무한 재귀 방지 (depth limit / total turn budget) 는 *Application 책임*.

**parent cancel 전파**: `ToolExecCtx.cancel` 이 sub-agent 까지 자동 전파 — `SubAgentTool::execute` 의 watcher task 가 parent.cancelled() 감지 → sub.cancel() 발동. `fug-loop::task::ActiveTask::cancel_handle()` 가 그 통로.

**cancel_safety**: `RequiresCleanup` 고정 — sub-agent abort 시 commits drain + cleanup grace 필요. `TaskToolRegistry` 허용 (T-9), `ChatToolRegistry` 도 FUG-55 이후 허용 (registry 차원 *Safe 만* 강제 폐기 — kernel C4 grace + `KernelConfig.tool_deadline` 가 abort 안전성 처리, *application 측 정책* 은 `ChatBehavior::before_tool` slot 자리). *Tool trait 레벨 loop-agnostic, registry 정책 양 loop 동일*.

### naming note — driver → distro → mode → loop rename (FUG-22 → FUG-23 → FUG-24 → FUG-53)

이 layer 의 이름이 *4-step 정정* 됐다 — 외부 reader 가 history 를 따라가기 쉽도록 흐름 명시:

| 시점 | 이름 | 폐기 이유 |
|---|---|---|
| FUG-1 ~ FUG-22 | **`driver`** | OS device driver 와 의미 충돌 — OS driver 의 *port adapter* 의미가 fug 에선 *adapter layer* 에 정확 대응. fug 의 *상위 정책 layer* 를 driver 로 부르면 reader 오해. |
| FUG-23 | **`distro`** | Linux distribution 비유 — 처음엔 *kernel + 묶음* 의미로 적합해 보였으나, scope refine 후 *Linux distro = 두꺼운 bundle (kernel + libraries + tools + UI + 인프라)* 의미가 fug 의 *얇은 정책 layer* 와 mismatch. bundle over-promise. |
| FUG-24 ~ FUG-52 | **`mode`** | *use case 별 동작 양식 + 정책 묶음* 의미가 그 시점 scope (책임 3가지) 와 정합해 보였으나, FUG-25 Application layer 도입 후 *mode* 의 *mutually exclusive 상태* 함의 (다크 모드 / 비행기 모드 류) 가 *Application 이 N 인스턴스 동시 운용* 현실과 mismatch 발견 (sub-agent tool 의 chat-app-안-task-spawn 패턴이 실증). |
| FUG-53 이후 | **`loop`** | *agent loop = lifecycle 의 직접 표현*. chat/task 의 *lifecycle 본질* (multi-turn vs 1-shot drain-before-outcome) 을 명명에 직접 박음. *동시 운용 가능 단위* 의미가 *mutually exclusive 함의 0*. *event/dispatch loop 와 의미 분리* 는 위 entry 명시. |

FUG-22 → FUG-23 → FUG-24 의 3-step 은 *η-1/θ-1 진입 전 (mode crate 0 개 상태)* 에 정정 — 코드 영향 0. FUG-53 의 4-step 은 *η/θ phase 완료 후 (9 crate ship 후)* 의 정정 — `fug-chat-mode` + `fug-task-mode` 두 crate 를 `fug-loop` 단일 crate + chat/task sub-module 로 통합 (얇은 통합) 동반.

과거 *history/zeta-\* 기획 문서*, *fug-23-distro-rename.md*, *fug-24-mode-rename.md*, *eta-1-chat-mode-skeleton.md*, *theta-1-task-mode-skeleton.md* 등 *결정의 흐름 고정 기록* 은 *그 시점의 단어 (driver / distro / mode)* 그대로 보존 — 외부 reader 가 본 naming note 로 *시점별 단어 매핑* 을 이해. 완료된 seogi task description (FUG-1 ~ FUG-52) 도 동일.

**OS device driver ↔ fug adapter** 비유는 FUG-23 의 결과 (`adapter` entry 참조) 그대로 유지 — 본 mode → loop rename (FUG-53) 의 영향 받지 않음 (adapter layer 무관).

### MCP (Model Context Protocol)

Anthropic 주도의 *외부 server 가 tool 정의 / 호출 / resource / prompt 표면을 표준화한 protocol*. Claude Code / Cursor / Continue 등 코딩 agent 가 채택 — 생태계 합류 의무.

fug 의 자리 = **MCP client wrapper** (FUG-62, `fug-tools::mcp` sub-module) + **Application 측 자동 register 공유 자리** (FUG-65 + FUG-69, `fug/src/app/shared/mcp` — FUG-142 로 구 `fug-app-mcp` crate 흡수). 외부 MCP server 를 fug-kernel `ToolRegistry` 에 합류시키는 adapter + application 측의 *config 발견 + 병렬 spawn + register* 단계:

**Adapter 자리 (FUG-62)**:

- **client 만** — fug 가 자체 MCP server 를 ship 하지 않는다 (rmcp `client` feature 만 활성, `server` 는 test fixture 자리만).
- **`ErasedTool` 직접 구현** — MCP tool 의 schema 가 *런타임* 결정 (server `tools/list` 응답). `Tool` trait 의 compile-time `type Args` / `type Details` 부적합. kernel `tool.rs` doc comment 의 *"직접 구현은 외부 API 호환 도구 (e.g. MCP) 어댑터에 한정"* 정합 — `McpTool` 이 최초 실증.
- **2 transport** — stdio (`TokioChildProcess`) + streamable HTTP (`StreamableHttpClientTransport` + reqwest). SSE-only client transport 는 rmcp 1.7 부재 — streamable HTTP 가 backward-compat 흡수.
- **2 auth** — `Bearer { token }` (정적 token) + `OAuth2(OAuth2Config)` (`client_credentials` grant). `authorization_code` 사용자 브라우저 흐름은 Future Work.
- **cancel_safety = `Unsafe` 하드코딩** — 외부 서버 동작 불투명. per-server override Future Work.

**Application register 자리 (FUG-65)**:

- **2 source 합성** — project (cwd `.mcp.json`) + global (`dirs::config_local_dir()/fug/mcp.json`). 동일 name 충돌 시 project 가 global override + 알림 warning. Claude Code / Cursor 형식 호환 (`mcpServers` top-level 묶음).
- **병렬 spawn** — `tokio::task::JoinSet` N 개 동시 `McpServer::connect`. App 시작 latency = max(handshake) 보장.
- **partial failure 정책** — spawn 실패 / handshake 실패 / duplicate tool name 충돌 시 warning collect + 그 server / tool 만 skip + 나머지 정상. FUG-54 skill discovery 패턴 정합.
- **공유 register 자리** — `fug/src/app/shared/mcp` (FUG-69 추출 → FUG-143 통합 후 FUG-142 로 구 `fug-app-mcp` crate 흡수) 가 registry-generic helper 보유 (`fug-loop::RegisterErased` trait 진입). `register_mcp_tools` / `register_mcp_server_tools` 가 chat (`ChatToolRegistry`) · task (`TaskToolRegistry`) 양쪽에서 *동일 호출*. D4 (fug-tools 가 도메인 모름) 정합 유지 — orchestration 은 *Application 자리* (adapter `fug-tools::mcp` 와 분리, chat / task 도메인 모르되 *공유 자리*).
- **lifecycle 보관** — chat-cli `AppContext.mcp_servers` / task-cli `Prepared.mcp_servers` field. struct field 선언 순서 (Rust drop 순서) 가 *idle 먼저 → mcp_servers 마지막* invariant — registry 안 tool 의 peer reference 해제 후 `Arc::try_unwrap` 마지막 reference 보장 + graceful shutdown.
- **narrow API 진화** (commit 2 진입 시 발견): `fug-tools::McpTool: Clone` + `fug-kernel::ToolRegistry::register_erased(Box<dyn ErasedTool>)` + `fug-loop::{ChatToolRegistry, TaskToolRegistry}::register_erased`. compile-time `T: Tool` 의 `register` 옆 자리.

permission gate (`Behavior::before_tool` slot) 는 application 책임 (default `PermissionPromptBehavior` — chat-cli 만, task-cli headless 정합). per-tool allowlist / denylist + skill `permissions:` override + `--yolo` flag 는 **FUG-67 자리 — 머지 완료**. MCP tool name 직접 매칭 (`[permission.mcp].allow / deny`) 정합 — *server prefix 부재* (D8 (A) 정합).

자세히 → [`docs/history/fug-62-mcp-wrapper.md`](../history/fug-62-mcp-wrapper.md) (adapter — D1~D5 / M1~M15) + [`docs/history/fug-65-mcp-register.md`](../history/fug-65-mcp-register.md) (application register — D1~D5 / M1~M17).

### hook (훅)

kernel pipeline 안에서 호출되는 *결정점*. 채널 메시지가 아닌 *trait callback*. loop가 구현해서 kernel에 주입. 예: `before_tool` (권한 체크), `after_tool` (결과 후처리), `transform_context` (메시지 가지치기), `convert_to_llm` (LLM 호환 변환), `should_stop` (조기 종료 결정). 모든 hook은 *deadline + abort signal* 일관 적용.

### Required practice

타입 시스템으로 강제 *못 하는* invariant를 보완하는 *코드 컨벤션 또는 테스트 패턴*. 예:
- `Stop::is_hard()`는 exhaustive match로 작성 (wildcard 금지) — 새 variant 추가 시 컴파일러가 case 추가 강제
- chat loop의 `register()`는 *test로 exercise* — Safe 도구 accept + Unsafe 도구 reject 둘 다 검증
- listener task의 `JoinHandle`은 loop가 들고 있어 shutdown 시 join

런타임 + 테스트 + 코드 리뷰가 enforcement 보완. 타입 enforcement보다 약하지만 *얕은 invariant*에 적합.

### phase 라벨 (γ, δ, ε, ζ, η, θ, ι)

디자인/구현 진행 단계의 내부 식별자. 그리스 문자 순서:
- **γ (gamma)**: 외부 I/O / 내부 stage 구조 결정 단계
- **δ (delta)**: stage별 세부 의무 + 코드 모양 결정
- **ε (epsilon)**: 부수 결정 (모듈 구조, 의존성 등)
- **ζ (zeta)**: kernel 구현 (workspace skeleton → stage 본체 → 테스트)
- **η (eta)**: chat loop 구현
- **θ (theta)**: task loop 구현

> 구 **ι (iota)** phase (`fug-harness` 공유 utility) 는 폐기됨 (FUG-38) — *loop* entry 의 "공유 패턴의 자리" 단락 참조. 후속 helper 가 발견 시점에 자기 자리로 흡수, micro-crate 추출 필요 시 *그 시점에 자기 task* 로 진입 (별 phase 라벨 가능).

각 단계 내 sub-step은 `ζ-1`, `ζ-2` 식. milestones 표 (tech-spec § 6) 참조.

## 결정 이유 (Rationale)

용어 통일은 디자인 문서 일관성의 기반. 같은 개념을 다른 단어로 부르면 *디자인 변경*인지 *표현 변경*인지 구분 어려워짐. 특히:

- **invariant vs rule vs constraint** — 우리는 invariant로 통일. "any 시점에 참" 의미가 가장 정확.
- **port vs interface vs trait** — Rust에선 trait이지만 디자인 문서에선 port (역할 강조).
- **stage vs phase vs step** — stage로 통일. ROP의 단위.
- **mailbox vs queue vs inbox** — actor 모델 정통은 mailbox.

## 코드 (Code)

*글로서리는 코드 동반 없음. 다른 문서가 코드 작성 시 이 글로서리 참조.*
