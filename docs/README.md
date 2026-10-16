# fug 문서

`fug` 프로젝트의 디자인 문서 모음.

## 문서 구조

- **[ground-truth.md](ground-truth.md)** — 프로젝트 *비전과 원칙*. 모든 결정의 합/불 판단 기준. *최우선 진실*.
- **[tech-spec.md](tech-spec.md)** — 프로젝트 전체 테크 스펙 (Summary / Background / Goals / Non-Goals / Plan / Milestones)
- **[concept/](concept/)** — 개념별 deep-dive. *현재 디자인 진실*. tech-spec의 Plan 섹션이 참조.

## 진실 우선순위 (충돌 시)

`ground-truth.md` > `concept/` > `tech-spec.md` > 개별 코드. 상위가 하위와 충돌 시 상위 우선. ground-truth § 마지막 표 참조.

> 공개본에는 작업 단위 기획 문서(`docs/history/`)를 넣지 않았습니다. 코드 주석과 tech-spec의 `FUG-NN`, `docs/history/...` 언급은 그 내부 기록을 가리킵니다.

## 읽는 순서

신규 reader:
1. `tech-spec.md` — 프로젝트가 무엇이고 왜 만드는지 파악
2. `concept/00-glossary.md` — 도메인 용어
3. `concept/01-invariants.md` — 시스템의 핵심 규칙
4. 나머지는 관심 주제대로

엔지니어 (구현 진입):
1. `tech-spec.md` (Section 5 Plan + Section 6 Milestones)
2. `concept/01-invariants.md` (강제할 규칙)
3. `concept/02-architecture.md` (구조)
4. `concept/04-stages.md` + `concept/05-types.md` (구현 대상)
5. `concept/08-deferred.md` (ζ에서 결정할 미세 사항)

## 문서 작성 컨벤션

각 concept 문서:

```
# 제목

> 한 줄 요약

## 개념 (Concept)
도메인 용어로 설명. 코드 없음.

## 결정 이유 (Rationale)
왜 이렇게 결정했는가, 대안과 트레이드오프.

## 코드 (Code)
*ζ 단계에서 작성. 현재 placeholder.*
```

tech-spec은 뱅크샐러드 6 섹션 형식 따름:
Summary / Background / Goals / Non-Goals / Plan / Milestones (+ Other Considerations).
