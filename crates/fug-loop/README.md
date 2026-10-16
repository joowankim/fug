# fug-loop

chat / task use case 의 *얇은 정책 wrapper* 통합 crate — `fug-kernel` 위에 박힌 loop layer 의 2 sub-module:

- **[`chat`](src/chat/)** — multi-turn interactive lifecycle (turn-boundary injection, --resume, ChatBehavior slot)
- **[`task`](src/task/)** — 1-shot autonomous lifecycle (drain-before-outcome heavy cleanup, Extractor + TaskOutcome)

본 README 는 *chat sub-module 의 Application 인터페이스 패턴* 위주 — task sub-module 은 § task sub-module 참조. 두 sub-module 은 *동일 shape 의 typestate / routing 패턴*, lifecycle 책임만 다름.

> 본 doc 의 *Application ↔ loop 인터페이스* 부분은 η-app (`fug-chat-cli`) / θ-app (`fug-task-cli`) 진입 시 실 마찰 기반으로 비파괴 갱신 가능. *영구 진실 아닌 표현*.

## 1. chat-loop 의 책임

`docs/concept/00-glossary.md § loop` 의 *loop 3 본질 책임* 중 chat-loop 의 구체화:

1. **Policy bundle** — `ChatHooks` (KernelHooks 5 method) + `ChatBehavior` slot (사용자 override 진입점, 4 method).
2. **Adapter selection** — `IdleChatBuilder` 가 `llm` / `clock` / `tools` / `behavior` / `persister` / `system_prompt` / `max_turns` / `config` 받아 kernel actor spawn.
3. **Handle consumption + routing dispatch** — internal routing task 가 kernel events / commits / outcomes → `ChatEvent` 변환·재발행 + persister 자동 save.

chat-loop 가 *직접 안 하는 것* (Application 책임 — `docs/concept/02-architecture.md § loop` line 82-87):

- 사용자 상호작용 / UI 렌더링
- **slash 명령 dispatch** (본 doc § 2-4)
- persistence orchestration (session 파일 선택, `--resume` 흐름 결정)
- error UX formatting
- auth / permission

## 2. slash command 패턴

slash command 의 *문자열 parsing / dispatch / UX* 는 **Application 책임**. fug 는 *그 명령들이 호출할 loop API* 만 제공.

표준 5 명령의 기존 chat-loop API mapping:

| 명령 | fug 측 표면 | 사용 패턴 |
|---|---|---|
| `/quit` | `QuitBehavior` + `QuitHandle` (η-2d) | `let (b, h) = QuitBehavior::new(); .behavior(b)` + Application 측 `h.request_quit()`. 다음 turn 종료 시 `Stop::StopAfterTurn` 자연 종료 |
| `/compact` | `CompactingBehavior` (η-2c) | `.behavior(CompactingBehavior { keep_last: N })` — `transform_context` slot 활용. 진짜 algorithm 은 *사용자 자작* `ChatBehavior::transform_context` impl |
| `/clear` | `IdleChat::shutdown()` + `IdleChat::builder()...` chain | *kernel actor re-spawn* 패턴. `IdleChat::clear()` 같은 편의 메서드 *부재* (§ 4 근거) |
| `/help` | **부재** (mode-agnostic) | Application 자체 표시 |
| `/save` | `Persister<C>` (η-2c) routing task 자동 save | `.persister(JsonlPersister::new(...)).session_id(SessionId(...))` 박으면 매 commit 자동 save. 명시 `/save` 진입점 부재 (auto-save) |

### `/quit` 예시

```rust,no_run
use fug_loop::chat::{IdleChat, QuitBehavior};
use fug_kernel::EmptyLlm;
use fug_types::NoCustom;

# async fn flow() {
let (behavior, quit_handle) = QuitBehavior::new();
let idle: IdleChat<NoCustom> = IdleChat::builder()
    .llm(EmptyLlm)
    .behavior(behavior)
    .build()
    .await;
let active = idle.start_with_text("hello").await;

// Application 측에서 사용자가 /quit 입력 시 (signal handler / UI 이벤트 등):
quit_handle.request_quit();

let (_outcome, _idle) = active.outcome().await;
# }
```

`QuitHandle: Clone` — Application 의 여러 자리 (UI 명령 처리, signal handler) 가 *동일 flag* 공유 가능.

### `/clear` 예시

`IdleChat::clear()` 같은 *편의 메서드 부재* 의도 — kernel actor re-spawn 비용 + builder configuration 보존 책임이 Application 자기 일.

```rust,ignore
// /clear handler in Application:
async fn handle_clear(
    idle: IdleChat<NoCustom>,
    config: &AppConfig,
) -> IdleChat<NoCustom> {
    idle.shutdown().await;  // 명시 종료 (ack + routing task join)
    IdleChat::builder()
        .llm(config.llm.clone())
        .behavior(config.behavior.clone())
        // ... Application 의 configuration 재적용
        .build()
        .await
}
```

## 3. Application dispatch loop (pseudo-code)

```rust,ignore
loop {
    let input = read_user_input().await;
    match parse_slash(&input) {
        Some("/quit") => {
            quit_handle.request_quit();
            // active.outcome().await 가 자연 종료 — 별 break 불필요
        }
        Some("/clear") => {
            idle = handle_clear(idle, &config).await;
            continue;  // 새 turn 입력 받기
        }
        Some("/help") => {
            display_help();  // Application 자체 표시
            continue;
        }
        Some(unknown) => {
            display_error(format!("unknown command: {unknown}"));
            continue;
        }
        None => {
            // 일반 user message — loop API 호출
            let active = idle.start_with_text(&input).await;
            // events / outcome 처리...
        }
    }
}
```

*compaction* 은 명령이 아닌 *세션 시작 시점 결정* (`.behavior(CompactingBehavior { keep_last })`) — runtime toggle 시 *새 IdleChat 재구성* 또는 *사용자 자작 `ChatBehavior` 의 internal flag*.

## 4. fug 가 *제공하지 않는 것*

다음은 *Application 책임* 으로 명시 보존 — fug 가 의도적으로 *trait / dispatcher / parser / 편의 메서드* 자리 *비워둠*:

| 항목 | 부재 근거 |
|---|---|
| `SlashCommand` trait + dispatcher | `docs/concept/02-architecture.md § loop` line 83 명시: *"slash 명령 dispatch — Application layer"*. 도입 시 *명령 표준화 책임 강제* → 모든 Application UX 강요 |
| 명령 parser (`/cmd args...` 분리) | string parsing 은 Application 자기 의미 (multi-line / quoted / unicode 등 정책 분기) |
| 표준 명령 이름 enum (`Command::Quit`, ...) | 같은 동기 — 명령 셋 자체가 Application 정의 |
| `IdleChat::clear()` 편의 메서드 | kernel actor re-spawn 비용 + builder configuration 보존 정책이 *편의 메서드 한 줄에 숨김* → § 7 자가 설명 위반. `drop(idle) + IdleChat::builder()` 가 비용 가시화 |
| `/help` 데모 helper | mode-agnostic, Application 자체 표시 책임 |
| `before_tool` / `after_tool` 슬롯 데모 (permission gate / sanitization 등) | η-app (`fug-chat-cli`) 진입 시 *실 UX 마찰 기반* 으로 작성 자리 (상상 기반 데모 회피) |

### 단일 ChatBehavior slot 제약

η-2b `IdleChatBuilder.behavior(...)` typestate slot 이 *1개* — `QuitBehavior` + `CompactingBehavior` 동시 사용 *불가*. 여러 behavior 필요 시 사용자가 *자기 합성 `ChatBehavior` impl* 작성:

```rust,ignore
use async_trait::async_trait;
use fug_loop::chat::{ChatBehavior, CompactingBehavior, QuitBehavior};

struct Combined {
    quit: QuitBehavior,
    compact: CompactingBehavior,
}

#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for Combined {
    async fn should_stop(&self, ctx: &HookCtx<'_>) -> bool {
        self.quit.should_stop(ctx).await
    }

    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        self.compact.transform_context(transcript, ctx).await
    }
}
```

`Box<dyn ChatBehavior<C> + Send + Sync>` forwarding impl (η-2b 도입) 활용 시 *런타임 분기* 도 가능 — `.behavior(Box::new(behavior) as Box<dyn ChatBehavior<C> + Send + Sync>)`.

---

## 5. task sub-module

`task` sub-module 은 chat 과 *동일 3 본질 책임* (Policy bundle / Adapter selection / Handle dispatch) — lifecycle 책임만 다름:

- **1-shot 진입점** — `IdleTask::start_with_text(prompt).await` 후 `ActiveTask::outcome().await` 1회. multi-turn `steer()` / `follow_up()` 부재 (cancellation-first)
- **drain-before-outcome** — `outcome()` 반환 = 이 run 의 모든 committed 메시지 `persister.save` 완료 보장 (heavy cleanup 강제)
- **Extractor + TaskOutcome** — routing task 가 outcome 수신 시 `Extractor` 적용 → 최종 텍스트 합성. `LastAssistantTextExtractor` default 제공
- **TaskHooks blanket impl** — `convert_to_llm` 만 override, 4 default (chat 의 `ChatHooks` 5 impl 과 차이)
- **TaskToolRegistry** — 이름 중복 차단 *만* (FUG-55 이후 `ChatToolRegistry` 와 *행동 동일* — chat 도 모든 cancel_safety 허용. *application 측 정책* 은 `ChatBehavior::before_tool` slot, η-2b 자리)
- **sub-agent tool 지원** — `ActiveTask::cancel_handle()` 가 parent cancel → sub abort 전파 통로 (FUG-35, `fug-tools::subagent` 의 통합 자리)

진입점:

```rust,ignore
use fug_loop::task::{IdleTask, LastAssistantTextExtractor};
use fug_kernel::EmptyLlm;

# async fn flow() {
let idle = IdleTask::builder()
    .llm(EmptyLlm)
    .extractor(LastAssistantTextExtractor)
    .build()
    .await;
let active = idle.start_with_text("research X and report").await;
let (outcome, _idle) = active.outcome().await;
// outcome.text — Extractor 합성 결과
# }
```

Application 가이드 (1-shot headless 진입점, cron / CI bot / supervisor / batch script) 는 reference 구현 `fug-task-cli` (θ-app, FUG-36) 참조.

---

## 6. Test Layout

`crates/fug-loop/tests/*.rs` (root level only) — cargo *integration test convention* 정합. 디렉토리 안 sub-module 패턴 (`tests/<dir>/<name>.rs`) 은 cargo 인식 0 (모듈 자리 처리, *integration test 아님*).

### Prefix 규칙

각 test 파일은 sub-module prefix 박음 — *어느 sub-module 의 통합* 인지 파일명만으로 명확:

- `chat_<name>.rs` — chat sub-module 통합 (`fug_loop::chat::*` 호출)
- `task_<name>.rs` — task sub-module 통합 (`fug_loop::task::*` 호출)
- prefix 없는 자리 — chat / task *공통 행동* 통합 (예: `duplicate_register.rs` — DuplicateName 회귀, 2 별 함수)

### 명시 호출

```bash
cargo test -p fug-loop --test chat_happy_path
cargo test -p fug-loop --test task_persistence_save
cargo test -p fug-loop --tests   # 모든 integration test
```

> **FUG-53 자리 부작용 정정 (FUG-56)** — 초기 *디렉토리 분리* 패턴 (`tests/chat/` + `tests/task/`) 이 cargo convention mismatch 로 *27 integration test 자리 dead* 였음. 본 작업 (FUG-56) 에서 *평면화 + prefix* 로 정정 + 동명 자리 중 `duplicate_register` 1 자리 통합. 자세: `docs/history/fug-56-tests-flatten.md`.

---

## 참조

- `docs/concept/00-glossary.md` — `loop` / `application` / `Persister` / `session` entry
- `docs/concept/02-architecture.md § loop` § chat — *loop 가 직접 안 하는 것* 목록 + sub-loop 폐기 영구화 (η-2d)
- `docs/history/eta-2b-chat-mode-extensions.md` — `ChatBehavior` slot 도입
- `docs/history/eta-2c-resume.md` — `Persister` + `CompactingBehavior` (transform_context slot reference impl)
- `docs/history/eta-2d-slash-command.md` — 본 README 의 디자인 근거 (`QuitBehavior` should_stop slot reference impl + slash command pattern + sub-mode 폐기 finalize)
- `docs/history/fug-38-harness-deprecation.md` — *dumping ground 부재* doctrine (본 README § 4 의 *fug 가 제공하지 않는 것* 근거)
