# Defensive Design (방어적 디자인)

> 10 추가 + 6 bottleneck 처리 + latency-transparent 계약 + 컴파일/런타임 보장 분류.

## 개념 (Concept)

### 10 추가 (특정 버그 카테고리 방어)

| # | 추가 | 막는 것 | 매핑 위치 |
|---|---|---|---|
| 1 | abort 분리 → CancellationToken | command 큐 가득 시 abort 늦어짐 | StageCtx.cancel |
| 2 | commits/outcomes `#[must_use]` (또는 split) | 영속화 receiver drop | KernelHandle |
| 3 | Shutdown: Graceful vs Immediate | shutdown 의도 모호 | KernelCommand 두 variant |
| 4 | Ready barrier | subscriber 0명 시 초기 이벤트 유실 | typestate ReadyHandle → ActiveHandle |
| 5 | Hook trait abort signal 인자 강제 | hook 무한 대기 | KernelHooks 시그니처 |
| 6 | loop-side typestate single-flight | TOCTOU race | RunToken (IdleLoop/ActiveLoop) |
| 7 | boundary task 패턴 | commits 막힘으로 kernel hang | loop 권장 패턴 |
| 8 | Hook deadline + default decision (권한 확인 `before_tool` 은 초과 시 막음) | hook hang | `KernelConfig.hook_deadline` / `permission_deadline` |
| 9 | LLM/tool port timeout + cancel grace | 외부 호출 hang | LlmClient/Tool trait 시그니처 |
| 10 | 모든 외부 의존 port trait | floor 1에 외부 코드 섞임 | 4 port: LlmClient, Tool, KernelHooks, Clock |

### 6 Bottleneck 분석

| # | bottleneck | 본성 | 처리 |
|---|---|---|---|
| B1 | agent 한 개 = 단일 task | I1 single-flight (의도) | 받아들임. multi-agent spawn으로 확장 |
| B2 | LLM 호출이 turn을 막음 | LLM 모델 본성 | 받아들임. streaming으로 UI 응답성 |
| B3 | sequential contagion | I4 정책 | 도구가 진짜 필요할 때만 sequential |
| B4 | commits backpressure | floor 1 디자인 | **추가 7 boundary task로 해결** |
| B5 | hook 무한 대기 가능 | floor 1 디자인 | **추가 8 deadline + default로 해결** |
| B6 | broadcast lagging | lossy 트레이드오프 | 받아들임 (commits는 lossless) |

→ floor 1이 *스스로 만드는* 병목 (B4, B5)은 모두 해소. B1~B3은 본질적, B6은 의도된 트레이드오프.

### Floor 1 latency 계약

```
T(floor 1 한 turn 처리)
  = T(transcript 변환, O(N))
  + T(LLM stream)            ≤ llm_deadline
  + Σ T(도구 실행)            ≤ Σ tool_deadline
  + Σ T(hook)                 ≤ Σ hook_deadline
  + Σ T(권한 확인)            ≤ Σ permission_deadline (None 이면 답할 때까지)
  + O(1) 내부 로직
```

모든 외부 호출이 *상한선*. floor 1 *내부*는 상수. floor 1이 *스스로 hang하는 케이스가 없음*:
- commits 채널 막힘 → boundary task가 정책 적용
- hook 무한 대기 → deadline + default
- LLM stream hang → llm_deadline 초과 → Stop(StreamError)
- tool cancel 무시 → grace period 후 leak + 진행
- loop mailbox 가득 → loop의 send.await가 loop에서 막힘 (kernel 영향 없음)

### 컴파일 타임 vs 런타임 보장 분류

#### 컴파일 타임 강제 (코드가 빌드 안 됨)

| 보장 | 메커니즘 |
|---|---|
| partial은 transcript 진입 불가 | `Partial<M>` ≠ `Committed<M>` |
| 검증 안 한 도구 실행 불가 | `Unvalidated.execute()` 메서드 없음 |
| 권한 체크 건너뛰기 불가 | `Validated.execute()` 메서드 없음 |
| LLM 호출 변환 단일점 | `LlmContext` private constructor |
| 종료 분기 빠뜨리기 불가 | `Stop` enum exhaustive match |
| 새 Stop variant 분류 빠뜨리기 불가 | `Stop::is_hard()`의 exhaustive match (wildcard 금지) |
| Single-flight 우회 불가 | `RunToken` typestate (loop) |
| Ready 전 명령 송신 불가 | `ReadyHandle → ActiveHandle` typestate |
| 영속화 channel drop | `#[must_use]` (warning 단계) |

#### 런타임 보장 (빌드는 통과, 런타임에 검사)

| 보장 | 메커니즘 |
|---|---|
| Hook이 deadline 안에 답함 | `tokio::time::timeout` + default decision |
| 허락받지 못한 도구는 실행 안 함 | `permission_deadline` 초과 → `Blocked { PermissionTimeout }`. chat 앱은 `None` 으로 두고 사용자의 답을 기다림 |
| 도구가 cancel signal honor함 | `CancellationToken` + grace period (안 honor 시 leak + 진행) |
| LLM stream의 stopReason 정확성 | adapter 책임 |
| transformContext 로직 정확성 | adapter/loop 책임 |
| 도구 결과 schema 일치 | serde 검증 |
| Resume 시 last message 적합 | 런타임 체크 → Stop::InvalidResume |
| Unsafe 도구를 Safe-only loop(예: chat)에 등록 차단 | `Tool::cancel_safety()` + loop의 `register()` 검증 → `Err` 반환 |
| Stop::is_hard() 분류 정확성 | exhaustive match + 단위 테스트 |

### 28건 알려진 버그 카테고리 처리

10 추가가 28 카테고리 중 *~12건* 부분/완전 해결.

#### 완전 해결 (5건)
- TOCTOU race (#1.1) — 추가 6
- 종료 인지 지연 (#1.2) — 추가 6
- Shutdown 큐 모호 (#4.2) — 추가 3
- commands 가득 abort (#5.2) — 추가 1
- 구독 0명 유실 (#9.3) — 추가 4

#### 부분 해결 (7건)
- commits drain 누락 (#2.2) — 추가 2 (warning만)
- Hook 무한 대기 (#3.2) — 추가 5/8 (받기만 강제)
- Steer+Abort 순서 (#4.1) — 추가 1
- commits 막힘 hang (#5.1) — 추가 1 + 7
- JoinHandle 누락 (#6.1) — 추가 2
- 이중 shutdown (#6.2) — 추가 3
- 부분적 다른 것들

#### 미해결 (16건) — 대부분 floor 2~5
- broadcast lagging 미복구 (loop 측)
- Hook 순환 deadlock (디자인 패턴)
- Hook panic surfacing (운영 처리)
- UpdateConfig 시점 (의미론 문서)
- broadcast 폭증 (튜닝)
- Drop 순서 (Rust 일반)
- Resume 분기 (loop typestate 가능)
- partial retain (UI 로직)
- 결과 추출 실패 (loop 도메인)
- Sub-agent isolation (도구 응용)
- LLM client race (외부)
- 메모리 누수 (compaction = floor 3)
- Custom C mismatch (직렬화 = floor 5)
- 등

## 결정 이유 (Rationale)

### 왜 abort를 commands에서 분리

commands mpsc(64)에 abort가 같이 있으면 *큐 가득 시* abort가 줄서서 늦어짐. abort는 *즉시 발동* 의미. 별도 CancellationToken은 송신/수신 모두 비차단.

### 왜 Shutdown을 두 종으로

loop의 *의도 표현*. Graceful (큐 다 비운 후) vs Immediate (cancellation 발동 + 즉시 종료). 한 명령으로 두 의미를 표현하면 모호.

### 왜 ready barrier가 typestate

문서로만 권장하면 *loop가 잊을 수 있음*. typestate `ReadyHandle → ActiveHandle`로 강제하면 ready 호출 *전*엔 명령 sender 자체가 없음. 컴파일 에러로 잡힘.

### 왜 hook이 deadline + abort 둘 다

서로 *다른 실패 모드*:
- timeout = kernel 자기 보호 (hook 슬로우 시 진행 보장)
- abort = 외부 의도 전달 (사용자 취소 시 hook 빠져나옴)

하나만 있으면 구멍. 둘 다 있어야 모든 실패에 대응. 모든 hook에 *일관* 적용해 hook 작성자 인지 부담 ↓.

### 왜 boundary task가 loop 책임

ROP에서 kernel은 *순수 데이터 producer*. commits를 어디로 보낼지는 *loop의 routing 정책*. boundary task는 그 routing의 일부. kernel이 boundary 패턴을 *강요*하면 loop 자유 박탈.

지금은 문서 권장만. 후속 helper 호출자가 *실제로 등장* 시점에 `fug-kernel` 내부 infra 또는 첫 외부 호출자 adapter crate 안 흡수 (FUG-38 — 구 `fug-harness` 자리 폐기, `00-glossary.md` *loop* entry "공유 패턴의 자리" 참조).

### 왜 latency-transparent가 *목표*

사용자 명시 요구: floor 1이 *스스로 만드는* 병목 0. 외부 지연은 *통과만* 시키고, 자체 처리는 O(1) 상수.

이게 안 되면 floor 1이 *불투명한 black box*가 되어 디버깅 어려움. floor 1을 *얇은 통과 layer*로 두면 응답 지연의 원인이 명확 (LLM이 느림 / 도구가 느림 / hook이 느림 / loop가 느림).

### 왜 28건 중 16건이 미해결

미해결 16건의 성격:
- *본질적으로 런타임 영역* (UI 로직, broadcast 튜닝, 외부 자원 race) — 10건
- *컴파일 타임 강제 가능하지만 비용* (Resume 분기, custom C mismatch) — 4건
- *floor 2~5의 책임* (메모리 누수 = compaction, hook panic surfacing = 운영) — 다수

floor 1이 *모든 것을 다루지 않음*이 사용자 목표. 미해결은 *상위 floor가 다룰 영역*.

## 코드 (Code)

*추가 1~10은 ζ-2 ~ ζ-5 단계에 걸쳐 구현.*

각 추가의 구현 위치:
- 1, 5, 9: 트레이트 시그니처에 박힘 (fug-kernel/src/ports/, hooks.rs)
- 2: KernelHandle 정의 (`#[must_use]` 어트리뷰트)
- 3, 4: KernelCommand variants + ReadyHandle typestate
- 6: 각 loop crate
- 7: 권장 패턴 문서. 후속 helper 자리는 kernel 또는 첫 호출자 adapter 안 (FUG-38 — 구 `fug-harness` 폐기)
- 8: KernelConfig.hook_deadlines + 호출 wrap (fug-kernel/src/stages/ 안)
- 10: 4 port trait (fug-kernel/src/ports/)
