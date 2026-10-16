# fug-llm

LLM provider adapter 통합 crate — `fug-kernel::LlmClient` port 의 *유일한 HTTP
진입점*. ground-truth § 4 외부 의존 격리 정합: fug-kernel / fug-types /
fug-loop 가 reqwest 의존 0 유지, 본 crate 가 *유일* 한 자리.

## 정책 — per-trait crate + provider sub-module

같은 `LlmClient` trait 을 impl 하는 provider adapter 들은 **본 crate 안 형제
sub-module** 로 자리. Cargo feature flag 로 provider 별 on/off:

```toml
[dependencies]
fug-llm = { version = "...", default-features = false, features = ["anthropic", "gemini"] }
```

`default = ["anthropic", "gemini"]` — 둘 다 default. 한쪽만 쓰면
`default-features = false` 후 명시.

다른 trait (`Persistence`, `Tool` 등) 의 adapter 는 *자기 trait 의 별 crate*
(`fug-jsonl-persister` 등). 자세히는 `docs/concept/02-architecture.md` § port /
adapter 패턴 의 *Adapter crate 정책* 표.

## Provider 표

| sub-module | feature | API | streaming | tool use | thinking | live test feature |
|---|---|---|---|---|---|---|
| [`anthropic`](src/anthropic/) | `anthropic` (default) | Messages API (`api.anthropic.com/v1/messages`) | SSE | ✓ | ✓ (extended thinking) | `live_anthropic` |
| [`gemini`](src/gemini/) | `gemini` (default) | Google AI Studio (`generativelanguage.googleapis.com/v1beta/...:streamGenerateContent?alt=sse`) | SSE | ✓ (function calling) | — (model-side only, FUG-79 M1) | `live_gemini` |

각 sub-module 의 내부 구조는 동일 4-module 패턴 (`wire` / `request` / `stream` /
`client`) — 둘을 비교하면 port 추상화가 무엇을 가리는지 자명.

## 사용 예시

### Anthropic Claude

```rust,no_run
use fug_llm::anthropic::AnthropicLlmClient;

let client = AnthropicLlmClient::builder()
    .api_key("sk-ant-...")
    .build();
# let _ = client;
```

### Google Gemini

```rust,no_run
use fug_llm::gemini::GeminiLlmClient;

let client = GeminiLlmClient::builder()
    .api_key("AIza...")
    .build();
# let _ = client;
```

두 client 모두 `fug_kernel::LlmClient` trait 을 impl — 동일 시그니처:

```rust,ignore
async fn stream<'a>(
    &'a self,
    req: LlmRequest,
    cancel: &'a CancellationToken,
) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>>;
```

`stream` 의 반환 BoxStream 은 `MessageStart` → 0..N `Chunk` / `ToolCallChunk` /
`ThinkingChunk` → `Done` 순으로 yield. 에러는 `Err(LlmError::Transport)` 또는
abort 시 `Err(LlmError::Aborted)` 1회 yield 후 stream 종료.

## Builder typestate

각 client 는 `NoApiKey` → `WithApiKey` typestate Builder. api_key 미설정에서
`.build()` 호출은 *컴파일 에러* (impl 자체 부재).

```rust,compile_fail
use fug_llm::gemini::GeminiLlmClient;

// api_key 미설정 → .build() 메서드 없음 → 컴파일 에러.
let _client = GeminiLlmClient::builder().build();
```

`api_key` field 는 private + `Debug` impl 이 `"***"` 마스킹 → panic backtrace /
log / `format!("{:?}", ...)` 어디서도 노출 0.

## 에러 자리

provider 의 HTTP 4xx/5xx / SSE parse 실패 / transport 단절 모두
`LlmError::Transport { msg }` 로 데이터화 (§ 6 errors-as-data). msg 모양:

- Anthropic: `anthropic 401: authentication_error: invalid x-api-key`
- Gemini: `gemini 429: RESOURCE_EXHAUSTED Resource has been exhausted.`

호출측 (`fug-loop::chat::stream_assistant` 등) 이 `Stop::StreamError { msg }` 로
wrap.

## 환경 변수 자리

본 crate 는 *환경 변수 직접 진입 0* — `api_key` 는 builder 가 받는 자리. 환경
변수 분기는 *application layer* (`fug-chat-cli` / `fug-task-cli` 의
`build_llm_client` 자리) 책임. 그 자리에서 `--model` prefix 기반으로
`ANTHROPIC_API_KEY` / `GEMINI_API_KEY` 분기.

## 통합 test

### mock (CI 자동 실행)

```bash
cargo test -p fug-llm
```

- `tests/anthropic_wiremock.rs` — 6 시나리오 (text turn / tool call / thinking /
  401 / mid-stream error / cancel).
- `tests/gemini_wiremock.rs` — 7 시나리오 (text streaming / tool_use / 4 default
  tool 호환 / 401 / 429 RESOURCE_EXHAUSTED / schema `$ref` fallback / cancel).

### live (manual, key 필요)

```bash
# Anthropic
ANTHROPIC_API_KEY=... cargo test -p fug-llm --features live_anthropic -- --nocapture

# Gemini
GEMINI_API_KEY=... cargo test -p fug-llm --features live_gemini -- --nocapture
```

CI 자동 실행 0 — 실 API key 부재 가정.

## Gemini 특이 자리 (FUG-79 M1)

본 진입의 *minimal* 자리 — 검증용 + 진입 자리 산출.

### 포함

- `gemini-2.5-flash` (및 `gemini-*` prefix 의 모든 모델) — streaming text +
  function calling + token usage 매핑.
- Google AI Studio API key 1개 (header `x-goog-api-key`) — 무료 tier 진입.
- schema 호환 fallback — `$ref` 포함 tool 만 setup 단계 stderr 경고 +
  declarations 에서 제외, 나머지 tool 정상 진입.

### 범위 밖 (후속 task)

- **Vertex AI endpoint** — GCP 계정 + service account auth (별 task).
- **OAuth / service account auth** — Google AI Studio API key 외 방식.
- **multimodal input** — 이미지 / 오디오 / 비디오.
- **builtin tool** — code execution / Google Search.
- **structured output** — `responseSchema` / JSON mode.
- **caching** — `cachedContent`.
- **batch API**.
- **thinking token 분리** — `candidatesTokenCount` 통째로 매핑 (Gemini 가 client
  side thinking 제어 자리 부재 — model id 가 결정).

자세한 결정 자리: [`docs/history/fug-79-gemini-adapter.md`](../../docs/history/fug-79-gemini-adapter.md).

## 참고

- `docs/concept/02-architecture.md § port / adapter` — adapter crate 정책.
- `docs/concept/03-ground-truth.md § 4` — 외부 의존 격리.
- `crates/fug-kernel/src/llm.rs` — `LlmClient` trait 시그니처.
- Anthropic Messages API: <https://docs.claude.com/en/api/messages>
- Google AI Studio: <https://ai.google.dev/api/generate-content>
