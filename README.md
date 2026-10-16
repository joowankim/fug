# fug

Rust로 만든 AI 에이전트 루프 커널과, 그 위에 올린 터미널 코딩 에이전트입니다.

[pi](https://github.com/earendil-works/pi)의 pi-agent-core(TypeScript)가 푸는 문제, 즉 LLM 응답 스트리밍과 도구 실행과 사용자 입력이 한 루프 안에서 뒤섞이는 문제를 그대로 옮기지 않고 Rust 타입으로 다시 설계했습니다. 지켜야 할 규칙은 문서나 컨벤션이 아니라 컴파일러가 검사하게 만드는 것이 목표입니다.

> 에이전트 루프를 Rust로 직접 설계해 보며 연습한 프로젝트입니다. 릴리스한 제품은 아닙니다.

## 무엇을 다르게 설계했나

pi-agent-core를 뜯어 보며 찾은 네 가지 문제와 fug의 답입니다.

| pi-agent-core | fug |
|---|---|
| 대화 기록을 루프와 Agent 상태 두 곳에서 따로 고친다 | actor 하나가 대화 기록을 혼자 갖고, 밖에서는 이벤트로만 본다 |
| 구독 콜백 하나가 관찰(로그·화면)과 결정(도구 실행 허용 등)을 같이 맡는다 | 관찰은 막지 않는 broadcast 이벤트로, 결정은 시간 상한이 있는 hook trait으로 나눴다 |
| `continue()` 하나에 재개, 조향 메시지 처리, 후속 메시지 처리라는 세 가지 뜻이 섞여 있다 | `Resume` 명령과 턴 경계의 큐 처리로 나눴다 |
| 밖에서 던진 예외를 잡아 가짜 이벤트를 만들어 끼워 넣는다 | 모든 실패를 데이터(`Stop` enum, 오류 도구 결과)로 다뤄 예외가 루프 경계를 넘지 않는다 |

전체 대응표는 [docs/concept/07-pi-mapping.md](docs/concept/07-pi-mapping.md)에 있습니다.

## 타입으로 막는 것

- **한 번에 실행 하나**: 대화 상태를 `IdleChat` / `ActiveChat` 같은 typestate로 표현해, 실행 중에 새 실행을 시작하는 코드는 컴파일되지 않습니다.
- **확정된 메시지만 기록**: 스트리밍 중인 메시지(`Partial<M>`)와 확정된 메시지(`Committed<M>`)가 다른 타입이라, 미완성 응답이 대화 기록에 들어갈 수 없습니다.
- **검증을 거친 도구 호출만 실행**: `UnvalidatedCall` → `ValidatedCall` → `PermittedCall` 순서를 타입으로 강제해, 인자 검증이나 권한 확인을 건너뛰고 도구를 실행할 수 없습니다.
- **정해진 경로로만 종료**: 루프가 멈추는 경로는 `Stop` enum의 8가지뿐입니다. 새 경로를 추가하면 exhaustive match 때문에 즉시 끝낼지(Hard), 후속 메시지를 확인할지(Soft)를 정하기 전엔 컴파일되지 않습니다.
- **외부 지연에 같이 멈추지 않음**: LLM, 도구, hook 호출마다 시간 상한을 두고 도구 취소에는 유예 시간을 둬서, 외부가 멈춰도 커널은 같이 멈추지 않습니다.

규칙 전체와 근거는 [docs/concept/01-invariants.md](docs/concept/01-invariants.md)에 있습니다.

## 구조

```mermaid
graph TD
    app["fug<br/>실행 파일 (chat · task · login)"]
    loop["fug-loop<br/>chat · task 정책"]
    llm["fug-llm<br/>LLM 어댑터"]
    tools["fug-tools<br/>기본 도구"]
    persister["fug-jsonl-persister<br/>세션 저장"]
    kernel["fug-kernel<br/>에이전트 루프 actor · port trait"]
    types["fug-types<br/>공유 타입"]
    app --> loop
    app --> llm
    app --> tools
    app --> persister
    tools --> loop
    loop --> kernel
    llm --> kernel
    tools --> kernel
    persister --> kernel
    kernel --> types
```

- **커널(`fug-kernel`)** 은 LLM, 도구, hook, 시계를 trait(`LlmClient` · `Tool` · `KernelHooks` · `Clock`)으로만 알고, 외부 SDK에 직접 의존하지 않습니다.
- **루프(`fug-loop`)** 는 사용 방식별 얇은 정책입니다. `chat`은 여러 턴 대화, `task`는 한 번 실행하고 끝나는 headless 실행입니다.
- **어댑터**: `fug-llm`은 Anthropic, Gemini, OpenAI(Chat Completions · Responses)를, `fug-tools`는 bash · read · write · edit · sub-agent · MCP 도구를 구현합니다.
- **sub-agent** 는 커널 API를 늘리지 않고 도구 하나로 만들었습니다.

## 실행해 보기

Rust 1.85 이상이 필요합니다.

```bash
cargo build --release -p fug              # target/release/fug
# 아래 예시는 target/release/fug를 PATH에 둔 경우입니다

export ANTHROPIC_API_KEY=...
fug chat                                  # 터미널 UI. 인자 없이 fug만 실행해도 같습니다
fug task --prompt "이 저장소를 요약해줘"    # 한 번 실행. 결과는 stdout, 진행 로그는 stderr
```

모델 이름 앞부분으로 프로바이더를 고릅니다(`claude-*`, `gemini-*`, `gpt-*`). API 키는 `--api-key` 또는 `ANTHROPIC_API_KEY` · `GEMINI_API_KEY` · `OPENAI_API_KEY` 환경 변수로 넘깁니다. ChatGPT 구독으로 쓰려면 `fug login openai`로 로그인한 뒤 `OPENAI_AUTH_MODE=oauth fug --model gpt-5`로 실행합니다.

`fug chat`에서는 이런 것을 쓸 수 있습니다.

- bash · read · write · edit 도구와 도구별 권한 확인
- MCP 서버 연결 (`.mcp.json`, Claude Code · Cursor와 같은 형식)
- skill (`--skill ./my-skill/SKILL.md`)
- 세션 저장과 재개(`--resume`), 대화 압축(`/compact`)

옵션 전체와 설정 파일(`fug.toml`)은 [docs/usage.md](docs/usage.md)에 있습니다.

## 숫자로 보면

- 크레이트 7개, Rust 코드 약 67,000줄(테스트·주석 포함)
- 테스트 약 1,500개. 실제 LLM을 부르는 테스트는 `live_anthropic` feature로 분리해, 기본 빌드에서는 API 키와 네트워크 없이 돕니다.
- 2026년 5월부터 7월까지 비공개 저장소에서 PR 148개로 개발한 뒤, 공개용으로 정리한 사본입니다.

## 문서

- [docs/ground-truth.md](docs/ground-truth.md): 비전과 원칙 7가지
- [docs/tech-spec.md](docs/tech-spec.md): 배경, 목표, 범위 밖, 계획
- [docs/concept/](docs/concept/): 용어, 불변식, 구조, 채널, 단계, 타입, 방어적 설계, pi-agent-core 대응표, 미룬 결정

코드 주석의 `FUG-NN`은 개발할 때 쓴 내부 작업 번호입니다.

## 라이선스

[MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 중 골라서 쓸 수 있습니다.
