# Fug Ground Truth

이 문서는 fug 프로젝트의 *비전*과 *원칙*을 정의한다.
모든 기획/디자인/구현 결정은 이 문서의 명제와 정합해야 한다.

기획 합/불 판단 시 질문: *"이 결정이 아래 원칙 중 무엇을 지지/위반하는가?"*

---

## 비전 (Vision)

자율 에이전트의 코어 문제를 **Unix 철학**과 **Rust 타입 시스템**으로 풀어내,
*작고 견고하며 외부에 latency-transparent*한 floor 1 라이브러리를 제공한다.

pi-agent-core (TypeScript)가 잘 푼 핵심 문제 — 메시지 처리, 도구 실행, 외부 통신의 인터리빙 — 을 1:1 포팅하지 않고 *재정의*한다. TypeScript의 한계로 흐려졌던 actor 경계, 메시지 모델, 결정점 분리를 Rust 타입으로 명확히 표현한다.

---

## 원칙

### 1. Unix 철학 계승

작은 컴포넌트가 *메시지로 통신*하고 *합성*되어 더 큰 시스템이 된다. 한 컴포넌트가 너무 많은 일을 하지 않는다.

- agent = process (한 흐름의 제어권)
- fork = sub-agent (도구로 표현, kernel API 아님)
- pipe = channel
- supervisor = 외부 (kernel 밖)

**위반 신호**: "이 결정이 컴포넌트를 *비대*하게 만드는가?" "외부 컴포넌트로 *대체 가능한 일*이 코어에 박혀 있는가?"

### 2. 타입으로 강제

invariant는 *코드 컨벤션* 또는 *문서 권고*가 아닌, **컴파일러가 검증하는 명제**다. typestate, exhaustive match, 별도 타입을 통한 enforcement를 적극 활용한다.

다만 *모든* invariant를 컴파일 타임에 박지는 않는다. *깊은 enforcement* (타입이 흐르는 모든 함수가 검증 지점)에 우선 투자하고, *얕은 enforcement* (1~2 곳 검증)는 runtime check로 충분하다 본다.

**위반 신호**: "이 invariant를 런타임 검사로만 잡고 있는데, 사실 *깊은 enforcement*가 필요한 게 아닌가?"

### 3. 얕은 책임, 깊은 보장

floor 1은 *적은 것만* 책임진다. 그 적은 것을 *깊이* 보장한다.

- 책임 안: invariant 강제, port 인터페이스, 종료 enum, 단일 actor task의 race-free 처리.
- 책임 밖: retry, circuit breaker, compaction, UI, metric, 다중 agent 조율, 결과 검증, LLM 비용 트래킹.

*책임 밖*은 명시적 non-goal로 선언되어 상위 floor(2~5)에 위임한다.

**위반 신호**: "이 책임이 floor 1에 *추가*되는데, 정말 floor 1의 일인가?"

### 4. 외부 의존 격리 (Port/Adapter)

LLM client, Tool, Hooks, Clock 등 외부 의존은 *trait*만 노출한다. 구체 adapter는 floor 1 *밖*에 둔다. floor 1 crate에 anthropic-sdk 같은 외부 SDK 직접 의존 0.

**위반 신호**: "kernel crate의 `[dependencies]`에 외부 제품/서비스 SDK가 들어가려 하는가?"

### 5. Latency-transparent

외부 지연(LLM, 디스크, 사용자)은 *통과*시키되 자체 지연을 만들지 않는다. 모든 외부 호출에 시간 상한이 박혀 있고, floor 1 내부에서 hang 가능성은 0이다.

worst-case latency = Σ(port adapter timeouts) + O(1) 상수.

**위반 신호**: "이 코드가 외부 결함이 발생했을 때 *함께 hang*되는가?"

### 6. Errors-as-data

예외/throw가 *루프 경계*를 넘지 않는다. 모든 실패는 enum variant 또는 data 형태로 인코딩된다. 종료는 명시적 `Stop` enum의 한 variant.

panic은 *프로그래머 오류* 외엔 사용 금지. 외부 결함은 *데이터*.

**위반 신호**: "이 함수가 *panic 또는 throw*로 비정상 종료를 표현하는가? 외부 결함도?"

### 7. 자가 설명 코드

코드 자체가 *공식 문서 역할*을 한다. 외부 사용자가 *코드만 읽고도* 사용법과 의도를 이해할 수 있어야 한다.

- 모든 *공개 API*에 doc comment (`///`) — 의도 / 예시 / required practice 포함.
- 테스트 코드는 *회귀 검증* + *API 사용 예시* 둘 다 — arrange/act/assert 명시적 구조.
- crate 상단 (`//!`)에 *crate의 책임*과 *사용 진입점* 안내.

**위반 신호**: "이 API를 *문서 없이*, 또는 *테스트 안 읽고* 누가 쓸 수 있는가?"

---

## 결정 진실 우선순위 (충돌 시)

| 우선 | 문서 | 종류 | 변경 빈도 |
|---|---|---|---|
| 1 | **`docs/ground-truth.md`** (이 문서) | 비전과 원칙 | 매우 드물게 |
| 2 | `docs/concept/` | 현재 디자인 진실 | task 완료 후 갱신 |
| 3 | `docs/tech-spec.md` | 현재 계획 | milestone 진행 시 |
| 4 | 개별 코드/주석 | 구현 디테일 | 작업마다 |

상위와 하위가 충돌하면 *상위가 우선*. 단 상위 변경은 *프로젝트 정체성 변경*에 해당 — 가볍게 하지 않는다.

기획 시 충돌 발견하면:
1. 충돌하는 원칙 식별
2. 충돌이 *오해*인지 *진짜 충돌*인지 판별
3. 진짜 충돌이면 *둘 중 하나*를 변경 (보통 새 기획을 다듬음, ground-truth는 가급적 안 건드림)
