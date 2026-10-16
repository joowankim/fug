# fug 사용법

빌드와 소개는 [README](../README.md)를 보세요.

## 명령

```
fug [공통 옵션] [chat|task|login] [subcommand 옵션]
```

무인자 `fug` 는 `fug chat` 로 진입한다.

### 공통 옵션 (global — subcommand 앞/뒤 어디서나)

| 옵션 | 의미 |
|---|---|
| `--model <NAME>` | LLM 모델. 부재 시 `CLI > config > 기본값(claude-opus-4-7)`. prefix 로 provider 분기 (`claude-*` / `gemini-*` / `gpt-*` · `o<digit>-*`). |
| `--api-key <KEY>` | provider API key. 부재 시 `--model` prefix 기반 env (`ANTHROPIC_API_KEY` / `GEMINI_API_KEY` / `OPENAI_API_KEY`). |
| `--system-prompt <TEXT>` | system prompt override. |
| `--max-tokens <N>` | provider `max_tokens` cap (기본 4096). |
| `--max-turns <N>` | 최대 turn 수 (부재 시 무제한). |
| `--sessions-dir <DIR>` | session 파일 디렉토리 (기본 `~/.local/share/fug/sessions`). |
| `--resume <SESSION_ID>` | 이전 session 복원. |
| `--config <PATH>` | config 파일 경로 (기본 `fug.toml` — 아래 Config 참조). |
| `--no-default-tools` | default 4 tool (`bash`/`read`/`write`/`edit`) 등록 생략. |

### `fug chat` (interactive TUI)

```bash
fug chat                                  # 무인자 fug 와 동일
fug chat --model claude-opus-4-7
fug chat --skill ./my-skill/SKILL.md --yolo
```

| chat 전용 옵션 | 의미 |
|---|---|
| `--skill <PATH>` | skill 진입 (repeatable). |
| `--no-skills` | skill discovery 비활성화. |
| `--yolo` | 모든 권한 자동 허용 (위험 — prompt 0). |

### `fug task` (1-shot headless)

```bash
fug task --prompt "리포지토리 요약해줘"
fug task --prompt-file plan.md --output-file out.txt --max-duration 300
echo "..." | fug task --prompt-file - 2>/dev/null   # 결과는 stdout, 진행 로그는 stderr
```

| task 전용 옵션 | 의미 |
|---|---|
| `--prompt <TEXT>` | 단일 prompt (with `--prompt-file` 상호 배타). |
| `--prompt-file <PATH>` | prompt 파일. |
| `--max-duration <SECS>` | 외부 timeout. |
| `--output-file <PATH>` | 결과를 stdout 대신 파일에 기록. |

exit code: 0 (soft stop) / 1 (hard stop·런타임 오류) / 2 (usage 오류).

### `fug login openai` (ChatGPT subscription OAuth)

```bash
fug login openai                 # browser callback flow
fug login openai --device        # device-code flow (headless)
fug login openai --auth-path ~/.codex/auth.json
```

이후 `OPENAI_AUTH_MODE=oauth fug --model gpt-5` 로 진입 (codex 호환 `~/.codex/auth.json`).

## Config — `fug.toml`

기본 경로 `~/.config/fug/fug.toml` (또는 `--config <PATH>`). top-level 평면 공통키 +
`[chat]` / `[task]` section override.

```toml
# top-level — chat·task 양쪽 default (공통 5키)
model = "claude-opus-4-7"
system_prompt = "Be concise."
max_turns = 50
max_tokens = 4096
sessions_dir = "~/.local/share/fug/sessions"

[chat]
model = "claude-sonnet-4-6"     # chat 한정 override (top-level 보다 우선)

[chat.permission]
auto_allow = false
allow_tools = ["read"]
# [chat.permission.bash]  allow = ["git", "ls"]  deny = ["rm"]
# [chat.permission.write] scope = ["./src"]
# [chat.permission.mcp]   allow = [...]  deny = [...]

[chat.compaction]
enabled = false
keep_last = 10

[task]
model = "claude-haiku-4-5-20251001"   # task 한정 override
max_duration = 300
```

**우선순위**: `CLI > [chat]/[task] section > top-level > 기본값`.

**MCP**: MCP server 정의는 `fug.toml` 이 아니라 `.mcp.json` (project cwd + global
`~/.config/fug/mcp.json`, Claude Code / Cursor 형식 호환) — chat·task 양쪽 공유.
