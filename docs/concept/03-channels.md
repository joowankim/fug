# Channels (외부 I/O 채널)

> kernel과 loop 사이 6개 통신 경로. lossless/lossy 보장이 API에 박힘.

## 개념 (Concept)

### 6 채널 표

| 채널 | 타입 | 방향 | 보장 | 용도 |
|---|---|---|---|---|
| **commands** | `mpsc::Sender(64)` | loop → kernel | lossless, ordered | 명령 (Start/Resume/Steer/FollowUp/Shutdown/UpdateConfig) |
| **events** | `broadcast::Sender(256)` | kernel → 관찰자 | **lossy** | UI/log/metric (잃어도 정합성 무관) |
| **commits** | `mpsc::Receiver(128)` | kernel → loop | lossless, ordered | 영속화 (transcript) |
| **outcomes** | `mpsc::Receiver(8)` | kernel → loop | lossless | run 종료 결과 (run당 1) |
| **abort** | `CancellationToken` | loop → kernel | 비차단 | 즉시 취소 (mailbox와 분리) |
| **hooks** | trait callback | kernel ↔ loop | 동기 | 결정점 (transform/convert/before/after/should_stop) |

### 채널 도식

```
┌─────────────────────────────────────┐
│             Loop                    │
└─┬───┬─────┬──────┬──────┬────────┬──┘
  │   │     │      │      │        │
  │ A │ B   │ C-1  │ C-2  │ C-3    │ A
  │ho │cmds │evts  │cmts  │outcs   │aborts
  │ok │mpsc │broad │mpsc  │mpsc    │CT
  │   │64   │256   │128   │8       │
  ▼   ▼     ▲      ▲      ▲        ▼
┌─────────────────────────────────────┐
│             Kernel                  │
│  (single tokio task)                │
└─────────────────────────────────────┘
```

### A. Commands (loop → kernel)

```
enum KernelCommand<C> {
    Start { prompts: Vec<Committed<AgentMessage<C>>> },
    Resume,
    Steer { message: Committed<AgentMessage<C>> },
    FollowUp { message: Committed<AgentMessage<C>> },
    UpdateConfig(ConfigPatch),
    Shutdown { kind: ShutdownKind, ack: oneshot::Sender<()> },
}

enum ShutdownKind { Graceful, Immediate }
```

**bounded(64)**: loop 버그로 명령 폭주 시 자연 backpressure. 정상 사용에선 1~2개로 충분.

**Single-flight 강제 위치**: kernel 아닌 loop. loop가 typestate `RunToken`으로 두 번째 Start 거부.

### B. Events (kernel → 관찰자)

```
enum AgentEvent<C> {
    AgentStart { run_id },
    TurnStart { turn_id },
    MessageStart { message: MessageRef<C> },     // ← 정확한 타입 ζ-2 결정 (08-deferred 참조)
    AssistantUpdate { partial: Partial<AssistantMessage>, delta },
    MessageEnd { message: Committed<AgentMessage<C>> },  // ← loop routing이 derive
    ToolStart { call_id, source_index },
    ToolUpdate { call_id, partial },
    ToolEnd { call_id, source_index, completion_index, result, outcome: ToolOutcome },
    TurnEnd { turn_id },
    AgentEnd,
}
```

**broadcast(256), lossy**: UI/log/metric 같이 *잃어도 정합성 무관*한 데이터. 구독자가 느리면 `Lagged(n)` 에러로 알림 — 구독자가 자기 상태 복구.

**`MessageRef<C>` 타입**: MessageStart에 들어가는 메시지의 *읽기 전용 뷰*. assistant streaming 시점엔 `Partial<AssistantMessage>` 기반, user/toolResult는 `Committed<AgentMessage<C>>` 기반. 통합 read-only view 타입으로 ζ-2에서 정확히 결정 (08-deferred 참조).

**MessageEnd 이벤트 유래**: stage가 yield 안 함. loop의 routing task가 commits 채널에서 받은 Commit을 보고 MessageEnd 이벤트를 derive해서 events broadcast로 fan-out.

### C-1. Commits (kernel → loop, 영속화용)

```
type CommitItem<C> = Committed<AgentMessage<C>>;
```

**mpsc(128), lossless**: transcript 영속화는 *하나라도 잃으면 안 됨*. loop가 단일 consumer로 받음. 디스크 쓰기가 느리면 *kernel이 기다림* (= 정상적인 backpressure).

**boundary task 패턴 권장**: loop가 commits를 *별도 boundary task*에 빠르게 넘기고, boundary가 디스크에 천천히 씀. kernel-disk 직접 결합 방지. floor 1을 *latency-transparent*로 만드는 핵심.

### C-2. Outcomes (kernel → loop, run 결과)

```
struct RunOutcome<C> {
    pub stop_reason: Stop,
    pub final_messages: Vec<Committed<AgentMessage<C>>>,
}
```

**mpsc(8), lossless, run당 1**: 한 KernelHandle 수명 동안 여러 run 가능. 매 run마다 outcome 1개.

### Abort (별도 CancellationToken)

`tokio_util::sync::CancellationToken`. commands와 *분리된* 경로.

**왜 분리**: commands mpsc가 가득 찼을 때 abort 명령이 큐 끝에 줄서면 늦어짐. abort는 *즉시 발동* 필요 → 별도 token.

loop는 `cancel_token.cancel()` 한 줄. kernel actor의 모든 await point에서 `tokio::select!`로 abort 분기.

### Hooks (trait callback)

```
trait KernelHooks<C> {
    async fn before_tool(...) -> Option<BlockReason>;
    async fn after_tool(...) -> Option<ToolResultOverride>;
    async fn transform_context(...) -> Vec<Committed<AgentMessage<C>>>;
    async fn convert_to_llm(...) -> Vec<LlmMessage>;
    async fn should_stop(...) -> bool;
}
```

**trait callback (channel 아님)**: hook은 *kernel을 막는* 결정점. 채널로 모델링하면 라운드트립 두 번 + 라우팅 부담. 그냥 함수 호출이 단순.

**일관 deadline + abort signal**: 모든 hook은 timeout으로 wrap, signal 인자로 받음. hook이 hang하면 default decision으로 진행.

## 결정 이유 (Rationale)

### 왜 multi-channel API

대안: 단일 stream `Stream<KernelOutput>` (ROP 순도 ↑).

선택: multi-channel.

이유: lossless 보장을 *loop 책임*으로 미루는 게 *덜 견고*. lossless를 *API 자체에* 박아두면 (mpsc로 commits/outcomes), loop가 잘못 라우팅해도 데이터는 안 잃음. ROP는 *kernel 내부* 제어 흐름에만 적용 (stage 합성). 외부 API는 multi-channel.

### 왜 events는 lossy

UI/log/metric은 *잃어도 정합성 무관*. broadcast가 자연 (다중 구독, 비차단). 잃는 비용 << backpressure 비용.

대신 *MessageEnd 같은 commit 동반 이벤트는 자동 derive*. loop routing이 commits 채널에서 Commit을 받아 events에도 fan-out. UI는 events 구독으로 충분.

### 왜 commits는 mpsc lossless

transcript 영속화 누락 = *transcript에 구멍*. 다음 LLM 호출이 incomplete context로 진행 → 에이전트 행동 망가짐. 절대 잃으면 안 됨.

mpsc + bounded backpressure → kernel이 영속화 속도에 묶임. 이게 부담이면 *boundary task*로 격리.

### 왜 outcomes 별도 mpsc

`AgentEvent::AgentEnd`에 outcome을 박는 안도 있었지만 events가 lossy라 outcome 잃을 위험. 별도 mpsc로 안전. run당 1개씩이라 큐 작아도 충분 (8).

### 왜 abort가 별도

commands mpsc(64)에 같이 두면 *큐 가득 시* abort가 줄서서 늦어짐. abort는 *즉시 발동* 의미. CancellationToken은 송신자/수신자 모두 비차단.

### 왜 hook이 callback (channel 아님)

hook은 *결정점* — kernel이 다음 행동을 *기다리는* 자리. channel로 모델링하면:
1. kernel이 "권한 묻기" 메시지 보냄
2. hook task가 받음
3. 처리
4. 응답 메시지 보냄
5. kernel이 받음

라운드트립 + 라우팅 부담. trait method 호출은 *단일 await*. hook이 loop 코드 안 함수 호출이라 cheap.

### 왜 ready barrier

loop가 KernelHandle 받자마자 명령 보내면, 첫 이벤트가 *0 subscriber* 상태에서 emit → 유실. 이를 막기 위해:

> kernel은 loop의 명시적 `ready()` 호출 전엔 명령 처리 안 함.

typestate `ReadyHandle → ActiveHandle`로 강제. ready 호출 = handle 변환. 변환 후에야 명령 sender 사용 가능.

ζ-5c 박힘: `ReadyHandle::ready()` 가 oneshot signal 로 actor 에게 변환 통지 — actor 는 signal 수신 전엔 command loop 진입 안 함.

## 코드 (Code)

*ζ-3 (fug-kernel skeleton) 단계에서 작성.*

예상 위치:
- `fug-kernel/src/handle.rs` — `KernelHandle`, `ReadyHandle`, `ActiveHandle`
- `fug-kernel/src/command.rs` — `KernelCommand`, `ShutdownKind`
- `fug-kernel/src/event.rs` — `AgentEvent` (in fug-types?)
- `fug-kernel/src/outcome.rs` — `RunOutcome`
- `fug-kernel/src/hooks.rs` — `KernelHooks` trait
