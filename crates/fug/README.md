# fug-chat-cli

`fug-loop::chat` + `fug-llm` + `fug-jsonl-persister` 위에 박힌 *Claude Code-like TUI reference application* — η-1/η-2a/η-2b/η-2c/η-2d 5 phase 산출물의 *첫 외부 호출자*. 사용자가 fug 의 *조립 패턴 + 흐름* 을 *실 동작 binary* 로 체감하는 자리.

> Application layer 의 reference — `docs/concept/02-architecture.md § application` 의 *fug 가 제공 (선택)* 자리. 실 사용자 application (Claude Code / seogi / IDE plugin 등) 은 외부.

## 빠른 시작

### Anthropic Claude (default)

```bash
export ANTHROPIC_API_KEY="sk-ant-..."
cargo run -p fug-chat-cli
```

### Google Gemini

```bash
export GEMINI_API_KEY="AIza..."
cargo run -p fug-chat-cli -- --model gemini-2.5-flash
```

### OpenAI (API key, FUG-127)

```bash
export OPENAI_API_KEY="sk-..."
cargo run -p fug-chat-cli -- --model gpt-4o
```

`gpt-*` 또는 `o<digit>-*` prefix (예: `gpt-4o` / `o4-mini`) 는 OpenAI Platform
API (`api.openai.com/v1/responses`) 진입.

### OpenAI (ChatGPT subscription OAuth, FUG-127 + FUG-130)

ChatGPT subscription (Plus / Pro / Team / Enterprise) 의 OAuth token 으로
*API key 발급 없이* 진입. FUG-130 부터 `@openai/codex` Node CLI 의존 없이
fug-chat-cli 가 자체 OAuth flow 수행 — Node.js 미설치 / headless (SSH /
Docker / CI) 환경 진입 가능.

```bash
# 1a. 데스크탑 — browser callback flow (default, PKCE S256 + 127.0.0.1 loopback)
cargo run -p fug-chat-cli -- login openai

# 1b. headless — device-code flow (RFC 8628)
cargo run -p fug-chat-cli -- login openai --device

# 2. chat 진입 — OPENAI_AUTH_MODE=oauth 명시
export OPENAI_AUTH_MODE=oauth
cargo run -p fug-chat-cli -- --model gpt-5
```

`login openai` 산출 자리 = `~/.codex/auth.json` (codex CLI 호환 schema,
권한 0600). 별 저장 자리 분리 시 `--auth-path /path/to/file.json` flag.

> ⚠ **회색지대 / personal-use 한정.** OpenAI 측 명문 sanction 부재 + 차단
> enforcement 부재 — 정책 변화 시 fug 의 OAuth 진입이 어느 시점에 차단될
> 수 있다. *자기 책임* 으로 사용. multi-user 운영 / self-hosted OAuth callback
> server 등은 비범위. fug 가 의존하는 비공식 endpoint:
> `chatgpt.com/backend-api/codex/responses` + `auth.openai.com/oauth/*`.

**보안 자리** (FUG-130):
- browser flow listener — `127.0.0.1` loopback only (외부 host callback 차단)
  + ephemeral port (kernel 할당) + 5분 timeout.
- PKCE S256 — Authorization Code interception 차단.
- state 매개 (32 byte CSPRNG → base64url) — CSRF 차단.
- token 저장 권한 0600 (Unix) — 다른 user 의 read 차단.

진입 시점 stderr 에 disclaimer 1회 출력. token 만료 임박 시 자동 refresh,
refresh 실패 시 `fug-chat-cli login openai` 으로 재로그인 후 다시 시도.

첫 turn 입력 (예: `hello`) → 실 provider API 와 streaming 대화. `/quit` 또는 ctrl-c 로 종료.

> provider 선택은 `--model` prefix 로 자동 분기 (FUG-79 + FUG-127) —
> `claude-*` → Anthropic, `gemini-*` → Google AI Studio, `gpt-*` /
> `o<digit>-*` → OpenAI. 자세히는 § 명령행 옵션 / § 환경 변수.

## 명령행 옵션

| 옵션 | 의미 | 기본 |
|---|---|---|
| `--model <NAME>` | 모델 이름. prefix 로 provider 자동 분기 (FUG-79 + FUG-127) — `claude-*` → Anthropic, `gemini-*` → Google AI Studio, `gpt-*` / `o<digit>-*` → OpenAI | `claude-opus-4-7` |
| `--system-prompt <TEXT>` | system prompt — config / 코드 default 보다 우선 | 없음 |
| `--max-turns <N>` | 최대 turn 수 (kernel B8 Hard-stop). 부재 시 limit 없음 | 없음 |
| `--max-tokens <N>` | LLM provider `max_tokens` cap (Anthropic Messages API *required*) | `4096` |
| `--resume <SESSION_ID>` | `<sessions_dir>/<id>.jsonl` 로드 후 재개 | 없음 |
| `--config <PATH>` | config TOML 경로. 부재 시 `$XDG_CONFIG_HOME/fug/chat-cli.toml` 시도 → 부재면 default | 없음 |
| `--sessions-dir <DIR>` | session 파일 디렉토리 override | `$XDG_DATA_HOME/fug/sessions` |
| `--skill <PATH>` | 명시 skill (FUG-54) — `<name>/SKILL.md` 경로. repeatable, 우선순위 최강 | 빈 목록 |
| `--no-skills` | skill discovery 전체 비활성화 (FUG-54). 격리 환경 / 자동 진입 차단 자리 | `false` |
| `--no-default-tools` | default 4 tool (`bash` / `read` / `write` / `edit`) 등록 생략 (FUG-63). application 자작 tool 만 사용 | `false` |
| `--yolo` | 모든 권한 자동 허용 (FUG-67) — config / env 의 `auto_allow` 와 OR. 위험 자리 — 명시 인지 후 사용 | `false` |
| `--api-key <KEY>` | provider API key (env 보다 우선). 부재 시 `--model` prefix 기반으로 provider 별 env (`ANTHROPIC_API_KEY` / `GEMINI_API_KEY` / `OPENAI_API_KEY`) 진입. `--help` 출력 + log 노출 차단 | flag 또는 env 둘 중 하나 필요 (OAuth mode 진입 시 부재 가능) |

> `--model` prefix 가 `claude-` / `gemini-` 외 시 setup 단계 즉시
> `AppError::UnknownProvider` 반환. flag + env 둘 다 부재 시
> `AppError::MissingApiKey { provider }` — 사용자에게 어느 env 를 set 해야
> 하는지 안내.

## 환경 변수

| 변수 | 의미 |
|---|---|
| `ANTHROPIC_API_KEY` | `--model claude-*` 진입 시 API key 자리 (flag 부재 시). |
| `ANTHROPIC_AUTH_TOKEN` | `ANTHROPIC_API_KEY`·`--api-key` 가 없을 때 Anthropic 에 `Authorization: Bearer` 로 보낼 OAuth access token (예: `ant auth print-credentials --access-token`). 짧은 수명이라 만료되면 다시 받는다. |
| `GEMINI_API_KEY` | `--model gemini-*` 진입 시 API key 자리 (flag 부재 시, FUG-79). |
| `OPENAI_API_KEY` | `--model gpt-*` / `o<digit>-*` 진입 시 API key 자리 (flag 부재 시, FUG-127). `OPENAI_AUTH_MODE=oauth` 명시 시 미사용. |
| `OPENAI_AUTH_MODE` | OpenAI provider 의 인증 모드 분기 (FUG-127). `oauth` 명시 시 `~/.codex/auth.json` 빌려쓰기 + Codex backend endpoint 진입. 부재 또는 기타 값 → 기존 API key 흐름. |
| `FUG_PERMISSION_AUTO_ALLOW=1` | 모든 tool 호출 자동 허용 — prompt 0. config `[permission].auto_allow = true` 와 동등. |

## 키바인딩

### 입력 + 편집

| 키 | 동작 |
|---|---|
| `Enter` | 현재 입력 제출 |
| `Backspace` | 커서 이전 char 삭제 (UTF-8 / CJK 정합) |
| `←` / `→` | 커서 좌/우 이동 |
| `↑` / `↓` | 입력 history 이전/다음 |
| `Ctrl+C` / `Esc` | 취소 — active turn 의 정상 종료 또는 prompt 종료 |

### 스크롤 (대화 영역)

키 매핑은 vim 정합 — 입력 흐름 충돌 회피 정책 동봉.

| 키 | 동작 | 조건 |
|---|---|---|
| `PageUp` / `PageDown` | 1 viewport 위/아래 | 항상 |
| `Ctrl+u` / `Ctrl+d` | 1/2 viewport 위/아래 (vim half-page) | 항상 |
| `g` / `G` | 맨 위 / 맨 아래 점프 | *입력 buffer 비어 있을 때만* |
| 마우스 휠 | line 단위 위/아래 (FUG-81) | terminal 의 mouse reporting 활성 시 |

> `g` / `G` — buffer 안 비어 있으면 일반 char 입력으로 떨어집니다 (예: "good morning" 정상 입력). buffer 비어 있을 때 한해 스크롤 점프로 해석.

### 마우스 휠 미동작 시

iTerm2 / Terminal.app 등 일부 terminal 은 *mouse reporting 자체* 가 차단되어 있어 chat-cli 의 mouse capture 까지 event 가 도달하지 않습니다 (vim `:set mouse=a` 도 동일 미동작 — terminal 측 차단의 sign).

**iTerm2** — `Settings → Profiles → 현재 profile → Terminal → Reporting` 의 *"Disable session-initiated mouse reports"* checkbox 를 **OFF** 로 설정하면 mouse reporting 활성. 마우스 휠 line 단위 스크롤이 즉시 동작합니다.

**Terminal.app (macOS 기본)** — mouse reporting 미지원. 위 § 스크롤 의 키바인딩 (`PageUp/Down`, `Ctrl+u/d`, `g/G`) 으로 대체.

**Alacritty / Kitty / WezTerm** — 기본 mouse reporting 활성, 별 설정 부재.

## Slash 명령

`fug-loop/README.md` (η-2d) 의 *5 표준 명령* mapping — fug 의 *Application 책임* 명시 정합.

| 명령 | 동작 |
|---|---|
| `/quit` | `QuitHandle::request_quit()` → 현재 turn 완료 후 자연 종료 |
| `/help` | 이 README 의 명령 표 요약을 상태 라인에 표시 |
| `/save` | auto-save 동작 알림 (η-2c routing task 가 매 commit 자동 fsync) |
| `/clear` | *미지원* (현재 build) — `--resume` 으로 새 session 시작 권장 |
| `/compact [N]` | *runtime toggle 미지원* — `[compaction].enabled = true` config 진입 시점 결정 |
| `/skill:<name> [args]` | FUG-54 — SKILL.md body 합성 → user message 전송 (idle 자리 `start_with_text`, active 자리 `follow_up_text`). 아래 § Skills 참조 |
| `/<unknown>` | 상태 라인에 unknown 표시 (silent fallback) |

명령은 모두 *Application-local enum + parser* (`src/slash.rs`) — fug 표면 부재.

## Skills

agentskills.io canonical spec 정합 (Claude Code / Pi / mirip 와 동일 형식) — *1 source 다 도구 reuse* 의도 (FUG-54, M1 *minimal viable*).

### 형식 — `<name>/SKILL.md`

```markdown
---
name: my-skill
description: 짧은 한 줄 설명
---
이 자리에 markdown body. `/skill:my-skill` 호출 시 *그 turn 의 user message*
자리에 합성. args 가 있으면 끝에 `\n\nUser: <args>` append.
```

규칙:
- 디렉토리 명 = frontmatter `name` strict (case-sensitive). 불일치 시 startup warning.
- frontmatter delimiter = `---` (YAML 표준). 첫 줄 `---` 부재 시 reject.
- frontmatter 안 인식 키 = `name:` (필수) + `description:` (옵션) + `tools:` (옵션, FUG-63). 다른 키 silent ignore.
- quoted value (`name: "foo"`) / multi-line value 미지원 — unquoted single-line 만.

### `tools:` 필드 (FUG-63)

skill turn 동안 *허용 tool name set* 강제 — set 외 호출은 `PolicyViolation` 즉시 차단 (사용자 confirmation prompt 거치지 않음). 책임 분리:

- **부재** = 모든 tool 허용 (기존 동작 보존)
- `tools: [read, edit]` 또는 `tools: read, edit` = 그 list 의 tool 만 허용
- `tools: []` = *모든 tool 차단 강한 격리* (instructions-only skill 의 명시 표현)

```markdown
---
name: review-only
description: 코드 리뷰 자리 — 파일 변경 금지
tools: [read]
---
이 skill 에서는 read 만 호출하여 코드를 검토한다. ...
```

multi-line YAML list (`tools:\n  - read\n  - edit`) 형식은 *미지원* — inline 2 형식만 (Future Work).

skill turn 경계 = *single user input boundary* — `/skill:<name>` 진입 시 subset 활성, 다음 plain user input 진입 시 deactivate. multi-step tool_use 안에서는 subset 유지.

### `permissions:` 필드 (FUG-67)

skill turn 동안 *category 별 권한 정책 override* — config `[permission.*]` 보다 우선. `tools:` 의 *허용 set membership* 과 다른 자리 — `permissions:` 는 *3-way (Allow / Deny / fall-through)* 명시 정책.

```markdown
---
name: refactor-src
description: src 디렉토리 안 refactor — bash 금지, write 만 허용
permissions: bash=deny, write=allow
---
이 skill turn 동안 bash 호출은 차단되고 write 는 config scope 무관 자동 허용. ...
```

형식 — 2 inline form 지원 (`tools:` 패턴 정합):

- `permissions: bash=deny, write=allow` (comma-separated key=value)
- `permissions: [bash=deny, write=allow]` (bracket inline)

category key = `bash` / `write` / `mcp` (위 § Permission gate 의 분류 정합). value = `allow` / `deny`. 알 수 없는 action 은 silent ignore, 알 수 없는 category 는 entries 에 보존되지만 분기 자리에서 무영향 (forward-compat).

skill turn 경계는 `tools:` 와 동일 — `/skill:<name>` 진입 시 활성, 다음 plain user input 진입 시 deactivate.

**우선순위 주의** — skill `permissions: bash=allow` 가 config `[permission.bash].deny` 보다 우선. skill 작성자 자가 책임 (security-loosening 의도 명시 자리). `--yolo` 가 skill / config 모두 위 — yolo 활성 시 skill `deny` 도 무력화.

### `output_limits:` 필드 (FUG-64)

skill turn 동안 *tool 결과 size cap + spill to file* — 큰 tool 출력이 LLM context 를 잠식하지 않도록 *명시 cap + 후속 turn read tool 자기 참조* 패턴. fug-tools 의 *raw truncate (bash 10KB / read 50KB)* 위 layer.

```
---
name: long-task
output_limits: default=50KB, bash=200KB, read=500KB
---
이 skill turn 동안 모든 tool 결과는 50KB cap. bash 는 200KB, read 는 500KB. ...
```

형식 — 2 inline form 지원 (`tools:` / `permissions:` 패턴 정합):

- `output_limits: default=50KB, bash=200KB` (comma-separated key=value)
- `output_limits: [default=50KB, bash=200KB]` (bracket inline)

key:

- `default` — 모든 tool 의 fallback cap. 부재 시 *cap 미명시 tool 은 passthrough* (override 0).
- 그 외 — tool name 키. builtin (`bash` / `read` / `write` / `edit`) + MCP tool name 동일 자리 (MCP server 의 tool name 직접).

byte size — `K`/`KB` (1024 단위) / `M`/`MB` (1024² 단위) / `B` (정수) / suffix 부재 (bytes 직접). case-insensitive. 알 수 없는 suffix → silent ignore (entry 부재 = passthrough).

cap 초과 시 동작:

1. *spill to file* — 전체 결과를 `$TMPDIR/fug-{session_id}/{tool}-{call_id}.log` 자리에 write
2. *LLM 측 truncate* — head/tail keep + marker 에 spill 파일 경로 포함:
   ```
   [... N bytes omitted, full output at /tmp/fug-chat_20260531_120000_abcd/bash-c_42.log ...]
   ```
3. LLM 이 후속 turn 에 `read` tool 로 spill 파일 자기 참조 가능

spill 실패 (디스크 풀 / 권한) 시 → warn (stderr) + truncate-only fallback (marker = `spill unavailable`). cap 자체는 유효.

cleanup — 정상 종료 시 `$TMPDIR/fug-{session_id}/` 즉시 삭제. 앱 시작 시 7-day 초과 `$TMPDIR/fug-*/` 디렉토리 sweep (crash orphan 정리).

skill turn 경계는 `tools:` / `permissions:` 와 동일 — `/skill:<name>` 진입 시 활성, 다음 plain user input 진입 시 deactivate.

multi-line YAML (`output_limits:\n  default: 50KB\n  bash: 200KB`) 형식은 *미지원* — inline 2 형식만 (Future Work).

### 위치 + 우선순위

| source | 위치 | 우선순위 |
|---|---|---|
| **CLI** | `--skill <name>/SKILL.md` (repeatable) | 최강 — project / global 둘 다 override |
| **project** | cwd `.agents/skills/<name>/SKILL.md` | 중간 — global override |
| **global** | `~/.agents/skills/<name>/SKILL.md` | 가장 약함 |

같은 `name` 충돌 시 *우선순위 표 그대로* override. ancestor scan (git root 까지 cwd 위로 탐색) 부재 — 현재 cwd 한 자리만.

### 호출

```
/skill:my-skill                    # body 만 user message 자리
/skill:my-skill some extra context # body + "\n\nUser: some extra context"
```

호출 시점 = idle (active turn 부재) → `start_with_text` 로 새 turn 시작. active (turn 진행 중) → `follow_up_text` 로 inject. 둘 다 jsonl transcript 영구화 — `--resume` 시 LLM context 자연 진입.

### 부재 / parse 실패 UX

- *startup warning* — fixture 부재 / frontmatter 깨짐 / name mismatch 자리에 stderr 1회 `"warn: skill 'X' parse failed: <reason>"` 출력. TUI raw mode 진입 *전* 자리.
- *runtime unknown* — `/skill:nonexistent` 입력 시 상태 라인 `"unknown skill: nonexistent"`, fug-loop 호출 0.
- *body 비우면 안 됨* — 빈 body 의 합성 결과 = 빈 user message → Anthropic API reject.

### 자리 분리 — instructions only (M1)

본 build 의 skill scope = *body → user message 합성* 만. *system_prompt 영향 0*. 후속 진화 자리 (별 chore):

- **progressive disclosure** — descriptions 만 system_prompt inject (Pi 패턴) — LLM 이 *필요한 skill* 만 인지
- **`read` tool** — LLM 자동 load (도구 호출 1회 추가) — 진짜 agentskills.io spec 의 핵심
- **behavior override** — `globs` 등 frontmatter 확장 + `tools:` 의 deny-list / 정규식 확장

자세한 진화 자리: `docs/concept/00-glossary.md § skill`.

### 비활성화

격리 환경 / 자동 진입 차단 자리 — `--no-skills` flag. discovery + dispatch 둘 다 0.

### 외부 spec link

- agentskills.io: <https://agentskills.io/specification>
- Pi: `earendil-works/pi packages/coding-agent/docs/skills.md`

## Permission gate

agent 가 tool 을 호출하기 *직전* 사용자 confirmation prompt 표시. UI overlay 가 input pane 자리에 *modal* 로 나타남:

```
┌─ Permission Required ───────────────────────────────────────┐
│ Allow tool 'echo' to run? [y]es / [n]o / [a]lways            │
│ {"text":"hi"}                                                │
└──────────────────────────────────────────────────────────────┘
```

| 키 | 결정 |
|---|---|
| `y` / `Enter` | AllowOnce — 1회 허용 |
| `a` | AllowAlways — 이 tool 의 다음 호출은 prompt skip |
| `n` / `Esc` | Deny — `ToolError::Blocked { reason: UserDenied }` |

bypass: CLI `--yolo`, env `FUG_PERMISSION_AUTO_ALLOW=1`, 또는 config `[permission].auto_allow = true` 중 어느 하나라도 active 면 모든 호출 prompt 0 자동 허용 (FUG-67).

### 분기 우선순위 (FUG-67)

`before_tool` 의 5-step 분기:

1. **AllowAll** — `--yolo` / env / config.auto_allow 의 OR. 모든 정책 우회 → 즉시 None.
2. **skill 정책** — skill 의 frontmatter `permissions:` 가 활성인 turn 동안 category 별 `Allow` / `Deny` 즉시 분기. 부재 시 fall-through.
3. **config 정책** — `[permission.bash]` / `[permission.write]` / `[permission.mcp]` sub-section. category 별 매칭 → Allow / Deny / fall-through.
4. **AllowAlways 누적** — `a` 키로 사용자가 *항상 허용* 선언한 tool name.
5. **prompt** — 위 단계 모두 fall-through 시 사용자 confirmation.

skill 정책이 config 보다 우선 — *skill 작성자가 자기 turn 의 권한 자리를 좁히거나 푸는 자리*. `--yolo` 는 모든 정책 위에 — *위험 인지 + 우회* 의 의도 표현.

### config schema (`[permission.*]`)

```toml
[permission]
auto_allow = false
allow_tools = ["echo"]  # 항상 허용 (prompt 0)

[permission.bash]
allow = ["git", "ls", "cargo"]  # first-token 매치 → 자동 허용
deny  = ["rm", "sudo"]          # first-token 매치 → 자동 거부 (prompt 0)

[permission.write]
scope = ["./src", "./tests"]    # path prefix 매치 (cwd-relative + canonicalize)

[permission.mcp]
allow = ["read_file", "list_directory"]  # tool name 직접 매칭 — non-builtin tool
deny  = ["delete_file"]
```

category 분류 (M4):

- `bash` → `bash` tool 의 `command` 인자 첫 whitespace 토큰. deny 우선.
- `write` → `write` / `edit` tool 의 `path` 인자. scope 의 어떤 prefix 와도 매치되면 Allow, 미매치 시 Deny (보호선). scope 빈 list 시 fall-through.
- `mcp` → 4 default tool (`bash` / `read` / `write` / `edit`) 외 모든 tool name. FUG-65 의 MCP tool 자연 합류 자리. deny 우선.
- 그 외 (`read` 등) → fall-through (기존 동작 보존).

## Config TOML

기본 경로: `$XDG_CONFIG_HOME/fug/chat-cli.toml` (linux), `~/Library/Application Support/fug/chat-cli.toml` (macOS), `%APPDATA%\fug\chat-cli.toml` (Windows). 부재 시 silent default.

```toml
[default]
model = "claude-opus-4-7"
system_prompt = "You are concise."
max_turns = 50
sessions_dir = "/path/to/sessions"

[permission]
auto_allow = false
allow_tools = ["echo"]  # 항상 허용 (prompt 0)

[compaction]
enabled = false
keep_last = 10
```

우선순위: **CLI > config > 코드 default**.

## Session 파일

기본 디렉토리: `$XDG_DATA_HOME/fug/sessions` (linux) / `~/Library/Application Support/fug/sessions` (macOS) / `%LOCALAPPDATA%\fug\sessions` (Windows).

format: `<dir>/<session_id>.jsonl` — jsonl append-only, 한 줄 = `AgentMessage<NoCustom>` JSON. `fug-jsonl-persister` (η-2c) 표면.

session id: `chat_YYYYMMDD_HHMMSS_xxxx` (auto-generated, alphanumeric + `_` 만).

`--resume <id>` 사용 시: `<sessions_dir>/<id>.jsonl` 의 transcript 를 사전 로드 + 새 turn 진입 가능.

## Tool 등록

본 build 의 *default 4 tool* (`bash` / `read` / `write` / `edit`, FUG-63) — Claude Code / Cursor / Continue 의 default 정합. `crates/fug-chat-cli/src/defaults.rs::register_default_tools` 가 `setup()` 안에서 호출되어 `ChatToolRegistry` 에 등록한다.

### opt-out

보안 정책 / 격리 환경에서 default 4 tool 자체를 부담스럽다면 `--no-default-tools` flag 활성 — registry 가 빈 상태로 시작 (application 자작 tool 만 사용).

```bash
fug-chat-cli --no-default-tools                                 # ANTHROPIC_API_KEY env 진입
fug-chat-cli --no-default-tools --model gemini-2.5-flash        # GEMINI_API_KEY env 진입
fug-chat-cli --no-default-tools --api-key "$MY_KEY"             # flag 직접 진입 (env 보다 우선)
```

### 사용자 자작 도구 추가

default 4 tool 옆에 자작 도구 추가는 *binary fork* 또는 *별 PR* 자리:

```rust
use fug_loop::chat::ChatToolRegistry;
use fug_kernel::Tool;
use fug_types::{CancelSafety, ToolSchema};

struct MyTool;

#[async_trait]
impl Tool for MyTool {
    fn name(&self) -> &str { "my_tool" }
    fn cancel_safety(&self) -> CancelSafety { CancelSafety::Safe }
    // ... schema / execute
}

let mut tools = ChatToolRegistry::new();
fug_chat_cli::defaults::register_default_tools(&mut tools).expect("default register");
tools.register(MyTool).expect("Safe tool registers OK");
```

`fug-chat-cli` 의 `app::run::setup` 의 `register_default_tools` 호출 뒤에 register 호출 추가 — *별 patch 또는 자기 fork*.

> chat-loop 의 정책 = 이름 중복 차단 만 (cancel_safety 정책 폐기, FUG-55). `crates/fug-loop/src/chat/registry.rs` 참조.

### subagent

`subagent` 는 default 부재 — factory 가 application-specific (LLM / system_prompt / tools 사용자 정의) 라 단일 default 형태 부재. application 이 `SubAgentTool` 직접 조립 (`fug-tools/README.md` § subagent).

## MCP server 자동 등록 (FUG-65)

`.mcp.json` (project) + `dirs::config_local_dir()/fug/mcp.json` (global) 두 source 의 MCP server 설정을 setup 단계에서 자동 로드 + 병렬 spawn + ChatToolRegistry 합류. Claude Code / Cursor 형식 호환 — 사용자가 그 도구 config 그대로 재사용 가능.

> 구현 자리 = `fug/src/app/shared/mcp.rs` (FUG-69 추출 → FUG-142 로 `fug-app-mcp` crate 흡수) 의 generic helper (`fug_loop::RegisterErased` trait 진입). `register_mcp_tools` / `load_mcp_configs` / `shutdown_mcp_servers` 가 chat (`ChatToolRegistry`) · task (`TaskToolRegistry`) 양쪽에서 *동일 호출* — orchestration 자리, adapter (`fug-tools::mcp`) 와 분리.

### 위치 + 우선순위

- **project**: cwd `.mcp.json` — 프로젝트 자기 디렉토리.
- **global**: OS 별 경로
  - macOS: `~/Library/Application Support/fug/mcp.json`
  - Linux: `~/.config/fug/mcp.json`
  - Windows: `%APPDATA%\fug\mcp.json`
- 동일 server name 충돌 시 project 가 global override + 알림 warning 출력.

### JSON 형식

stdio (Claude Code default — `type` 키 부재 시 stdio 진입):

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path"],
      "env": { "LOG_LEVEL": "debug" }
    }
  }
}
```

HTTP (`type` 키 명시 필수):

```json
{
  "mcpServers": {
    "api": {
      "type": "http",
      "url": "https://api.example.com/mcp",
      "headers": { "Authorization": "Bearer secret-token" }
    }
  }
}
```

`Authorization: Bearer ...` header 는 자동으로 `McpAuth::Bearer` 변환 (`headers` 안에서 제거 + auth 로 흡수).

### 부재 / 실패 UX

- `.mcp.json` 부재 (project + global 모두 0) → silent. default 4 tool 만 동작.
- 잘못된 entry / 알 수 없는 `type` / 필수 필드 누락 → stderr `warn: mcp: ...` + 그 entry 만 skip + 다른 server 정상 진입.
- spawn 실패 / handshake 실패 → stderr warning + 그 server 만 skip + 나머지 server 정상.
- duplicate tool name (두 server 가 동일 tool name export) → 둘째 등록 시 `DuplicateName` → warning + 그 tool 만 skip.

모든 warning 은 TUI raw mode 진입 *전* (skill discovery warning 옆 자리) 출력.

### opt-out

`.mcp.json` 파일 삭제 / rename 이 자연 opt-out. CLI flag `--no-mcp` 는 Future Work — 현재는 *파일 부재 = opt-out*.

### 권한

MCP tool 도 default `PermissionPromptBehavior` 를 거친다 (builtin 4 tool 과 동일 `before_tool` hook). per-tool allowlist / denylist / skill `tools:` subset 정합은 자동 — MCP tool name 도 기존 정책 메커니즘에 합류 (FUG-67 후속).

### Future Work

- **`--no-mcp` opt-out flag** — 현재는 `.mcp.json` 파일 삭제 / rename 만 opt-out 자리. `--no-default-tools` 와 합쳐 `--no-tools` mega flag 자리 검토.
- **`--mcp-config <PATH>` CLI flag** — project + global 외 사용자 명시 path 진입. 현재 두 default source 만.
- **`FUG_MCP_CONFIG` 환경변수 override** — CI / 격리 환경 진입 자리.

## 수동 검증

본 binary 의 e2e 검증은 *수동* (실 LLM provider API + 실 terminal raw mode).

**마지막 검증 일자**: 2026-06-06
**검증 model**: `gemini-2.5-flash` (Gemini, Google AI Studio 무료 tier) + `gemini-3.1-flash-lite` (부분)
**검증 결과**: `docs/history/fug-77-manual-validation-results.md` (FUG-77 — 13 시나리오 모두 PASS)

**검증 시나리오** (13개)

| # | 시나리오 | PASS 조건 요약 |
|---|---|---|
| 1 | startup | 5초 이내 prompt 영역 표시 + warning 0 |
| 2 | streaming 응답 | 첫 chunk 3초 이내 표시 + chunk 누적 + footer tokens |
| 3 | tool 호출 + permission allow | bash overlay → y → 결과 LLM 응답 포함 |
| 4 | skill 진입 | skill body 합성 + 활성 시 bash 즉시 차단 |
| 5 | resume | 이전 transcript 표시 + follow-up 정상 |
| 6 | permission deny | n → ToolError::Blocked → LLM deny 인지 |
| 7 | yolo bypass | `--yolo` 시 permission prompt 0회 |
| 8 | skill deny | skill 활성 + bash → PolicyViolation 즉시 |
| 9 | output_limits spill | 200B 초과 출력 → spill 파일 marker |
| 10 | MCP server 정상 | filesystem server spawn + tool registry 등록 |
| 11 | API key 부재 | raw mode 진입 전 명확 에러 + exit ≠ 0 |
| 12 | MCP server spawn 실패 | broken server warning + 다른 server 정상 |
| 13 | task-cli 1-shot | (task-cli README 참조) |

**검증 부산물**: FUG-77 수동 검증으로 발견·등록·머지된 fix/feature task 19건 (FUG-80~98).

## 참고

- `docs/history/eta-app-chat-cli.md` — 본 task 의 기획 + 디자인 결정.
- `docs/concept/02-architecture.md § application` — Application layer 책임 5개.
- `crates/fug-loop/README.md` (η-2d) — slash command pattern + ChatBehavior 합성 패턴.
- `crates/fug-llm/` — LLM provider adapter (anthropic + gemini sub-module).
- `crates/fug-jsonl-persister/` — session 영속화 adapter.
