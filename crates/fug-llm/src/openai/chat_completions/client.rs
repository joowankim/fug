//! `OpenAIChatCompletionsLlmClient` + Builder typestate + `impl LlmClient`.
//!
//! ground-truth § 4 외부 의존 격리 — reqwest 사용처는 본 client + responses
//! client. § 5 latency-transparent — SSE 첫 chunk 도착 즉시 yield + cancel
//! 우선 polling. § 6 errors-as-data — HTTP 4xx/5xx / transport / SSE parse
//! 실패 모두 `LlmError::Transport` 데이터화. § 2 타입으로 invariant 강제 —
//! `NoApiKey` → `WithApiKey` typestate 가 api_key 미설정 build 호출을 *컴파일
//! 에러* 화. *모델/endpoint 정합* 은 별 client 선택으로 사용자 의도 표시 —
//! `gpt-4o` 는 본 client, `o4-mini` 는 `OpenAIResponsesLlmClient`.

use std::fmt;

use async_stream::stream;
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmRequest;
use futures::stream::{BoxStream, StreamExt};
use tokio_util::sync::CancellationToken;

use crate::openai::error::format_http_error;

use super::{request, stream as sse, wire};

/// OpenAI API 의 default base URL.
const DEFAULT_BASE_URL: &str = "https://api.openai.com";
/// API version path — OpenAI 는 URL path versioning.
const API_VERSION_PATH: &str = "/v1";
/// `data: [DONE]` 의 raw text. SSE *비 JSON* stop 신호.
const DONE_SENTINEL: &str = "[DONE]";

// ─── Builder typestate ──────────────────────────────────────────────

/// api_key 미설정 marker — `OpenAIChatCompletionsLlmClientBuilder<NoApiKey>`
/// 상태에서는 `.build()` 메서드가 *컴파일 에러* (impl 자체 없음).
pub struct NoApiKey;

/// api_key 설정 marker — `OpenAIChatCompletionsLlmClientBuilder<WithApiKey>`
/// 만 `.build()` 가능.
pub struct WithApiKey(String);

/// `OpenAIChatCompletionsLlmClient` 의 빌더 — typestate `A` 가 api_key 설정
/// 여부를 컴파일 강제. `.api_key(...)` 호출이 `NoApiKey` → `WithApiKey` 전이.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::openai::OpenAIChatCompletionsLlmClient;
///
/// let client = OpenAIChatCompletionsLlmClient::builder()
///     .api_key("sk-...")
///     .build();
/// # let _ = client;
/// ```
///
/// # compile_fail — `NoApiKey` 상태에서 `.build()` 호출
///
/// ```compile_fail
/// use fug_llm::openai::OpenAIChatCompletionsLlmClient;
///
/// // api_key 미설정 → `.build()` impl 부재 → 메서드 미존재 컴파일 에러.
/// let _client = OpenAIChatCompletionsLlmClient::builder().build();
/// ```
#[must_use = "OpenAIChatCompletionsLlmClientBuilder must be .build()-ed"]
pub struct OpenAIChatCompletionsLlmClientBuilder<A = NoApiKey> {
    api_key: A,
    base_url: Option<String>,
    http_client: Option<reqwest::Client>,
}

impl Default for OpenAIChatCompletionsLlmClientBuilder<NoApiKey> {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenAIChatCompletionsLlmClientBuilder<NoApiKey> {
    /// 새 빌더 생성 — `NoApiKey` 상태에서 시작. `.api_key(...)` 로 전이.
    pub fn new() -> Self {
        Self {
            api_key: NoApiKey,
            base_url: None,
            http_client: None,
        }
    }
}

impl<A> OpenAIChatCompletionsLlmClientBuilder<A> {
    /// typestate 전이 — `A` 가 `WithApiKey` 로 교체된 새 빌더 반환.
    pub fn api_key(
        self,
        key: impl Into<String>,
    ) -> OpenAIChatCompletionsLlmClientBuilder<WithApiKey> {
        OpenAIChatCompletionsLlmClientBuilder {
            api_key: WithApiKey(key.into()),
            base_url: self.base_url,
            http_client: self.http_client,
        }
    }

    /// base URL override — 미설정 시 `https://api.openai.com`. proxy 또는
    /// mock server 진입점 변경에 사용.
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// reqwest `Client` override — 미설정 시 `reqwest::Client::new()`.
    /// 사용자가 timeout / proxy / TLS 설정 override 시 사용.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http_client = Some(client);
        self
    }
}

impl OpenAIChatCompletionsLlmClientBuilder<WithApiKey> {
    /// `OpenAIChatCompletionsLlmClient` 인스턴스 생성. `NoApiKey` 상태에선
    /// 본 메서드 impl 자체가 없어 호출 시 *컴파일 에러*.
    pub fn build(self) -> OpenAIChatCompletionsLlmClient {
        let base_url = self.base_url.unwrap_or_else(|| DEFAULT_BASE_URL.into());
        OpenAIChatCompletionsLlmClient {
            api_key: self.api_key.0,
            base_url,
            http_client: self.http_client.unwrap_or_default(),
        }
    }
}

// ─── Client ─────────────────────────────────────────────────────────

/// OpenAI Chat Completions API 의 `LlmClient` 구현. GPT family (gpt-4, gpt-4o,
/// gpt-3.5-turbo 등) 의 자연 endpoint. text streaming + function calling
/// 지원. reasoning round-trip 부재 (Chat Completions API 가 모델링 부재).
/// 멀티모달 / structured output 은 후속 task.
///
/// `api_key` 는 private field — 외부 노출 0. `Debug` impl 이 api_key 를
/// `"***"` 마스킹.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::openai::OpenAIChatCompletionsLlmClient;
///
/// let client = OpenAIChatCompletionsLlmClient::builder()
///     .api_key("sk-...")
///     .build();
/// # let _ = client;
/// ```
pub struct OpenAIChatCompletionsLlmClient {
    api_key: String,
    base_url: String,
    http_client: reqwest::Client,
}

impl OpenAIChatCompletionsLlmClient {
    /// 빌더 진입점. `NoApiKey` 상태에서 시작.
    pub fn builder() -> OpenAIChatCompletionsLlmClientBuilder<NoApiKey> {
        OpenAIChatCompletionsLlmClientBuilder::new()
    }
}

impl fmt::Debug for OpenAIChatCompletionsLlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAIChatCompletionsLlmClient")
            .field("api_key", &"***")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl LlmClient for OpenAIChatCompletionsLlmClient {
    /// 3 단계 outline:
    /// 1. `request::build` — LlmRequest → wire body. ReasoningTrace / Context
    ///    는 silent drop (Chat Completions 는 reasoning round-trip 부재).
    /// 2. `Self::send_request` — POST + status 검사. 4xx/5xx 는 Err.
    /// 3. `sse_event_stream` — SSE event → LlmStreamEvent + cancel 우선 polling.
    ///    `[DONE]` sentinel 은 inner JSON parse 이전에 분기.
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let built = match request::build(req) {
            Ok(b) => b,
            Err(e) => return single_err_stream(LlmError::Transport { msg: e.to_string() }),
        };

        let response = match self.send_request(&built).await {
            Ok(r) => r,
            Err(err) => return single_err_stream(err),
        };
        sse_event_stream(response, cancel.clone())
    }
}

impl OpenAIChatCompletionsLlmClient {
    /// POST + Auth header + 본문 직렬화 + status 검사. 2xx 일 때 response
    /// 그대로 반환, non-2xx 일 때 body 를 읽어 OpenAI standard error envelope
    /// 을 parse (실패 시 raw body fallback) → `LlmError::Transport`.
    async fn send_request(
        &self,
        built: &request::BuiltRequest,
    ) -> Result<reqwest::Response, LlmError> {
        let url = chat_completions_url(&self.base_url);
        let response = self
            .http_client
            .post(&url)
            .bearer_auth(&self.api_key)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&built.body)
            .send()
            .await
            .map_err(|e| LlmError::Transport {
                msg: format!("transport: {e}"),
            })?;

        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body_text = response.text().await.unwrap_or_default();
        Err(LlmError::Transport {
            msg: format_http_error(status, &body_text),
        })
    }
}

// ─── helpers ─────────────────────────────────────────────────────────

/// 단일 `Err` 만 yield 후 종료하는 stream.
fn single_err_stream<'a>(err: LlmError) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
    Box::pin(futures::stream::once(async move { Err(err) }))
}

/// SSE byte stream → `LlmStreamEvent` BoxStream. cancel arm 우선 (biased
/// select) — 응답 대기 중에도 cancel 즉시 반응. SSE byte parse 실패 또는
/// inner JSON parse 실패 시 `LlmError::Transport` yield 후 종료.
fn sse_event_stream<'a>(
    response: reqwest::Response,
    cancel: CancellationToken,
) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
    let sse_stream = response.bytes_stream().eventsource();
    Box::pin(stream! {
        let mut state = sse::StreamState::default();
        let mut sse_stream = sse_stream;
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    yield Err(LlmError::Aborted);
                    return;
                }
                next = sse_stream.next() => {
                    let Some(item) = next else { return };
                    let event = match parse_sse_event(item) {
                        Ok(e) => e,
                        Err(err) => {
                            yield Err(err);
                            return;
                        }
                    };
                    for result in sse::translate(&mut state, event) {
                        let is_err = result.is_err();
                        yield result;
                        if is_err { return; }
                    }
                }
            }
        }
    })
}

/// 한 SSE event byte stream 항목 → `wire::StreamEvent`. `[DONE]` sentinel 은
/// *inner JSON parse 이전* 에 raw `event.data` 비교로 분기 — `data: [DONE]`
/// 은 JSON 이 아니라 직접 parse 시 실패가 된다.
fn parse_sse_event(
    item: Result<eventsource_stream::Event, eventsource_stream::EventStreamError<reqwest::Error>>,
) -> Result<wire::StreamEvent, LlmError> {
    let event = item.map_err(|e| LlmError::Transport {
        msg: format!("openai sse parse: {e}"),
    })?;
    if event.data == DONE_SENTINEL {
        return Ok(wire::StreamEvent::Done);
    }
    serde_json::from_str::<wire::ChatCompletionChunk>(&event.data)
        .map(wire::StreamEvent::Chunk)
        .map_err(|e| LlmError::Transport {
            msg: format!("openai sse json parse: {e}"),
        })
}

/// `{base}/v1/chat/completions` 조립. Gemini 와 달리 model 은 URL 이 아니라
/// body 안에 동봉.
fn chat_completions_url(base_url: &str) -> String {
    format!("{base_url}{API_VERSION_PATH}/chat/completions")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_impl_masks_api_key() {
        // arrange
        let client = OpenAIChatCompletionsLlmClient::builder()
            .api_key("sk-SECRET12345")
            .build();

        // act
        let debug_str = format!("{client:?}");

        // assert — api_key value 노출 0, 마스킹 표시 존재.
        assert!(!debug_str.contains("SECRET"));
        assert!(!debug_str.contains("sk-"));
        assert!(debug_str.contains("***"));
        assert!(debug_str.contains(DEFAULT_BASE_URL));
    }

    #[test]
    fn builder_default_starts_with_no_api_key_state() {
        // arrange + act — 컴파일 가능 자체 확인 (Default::default 가 NoApiKey
        // 상태에서 시작).
        let _builder: OpenAIChatCompletionsLlmClientBuilder<NoApiKey> =
            OpenAIChatCompletionsLlmClientBuilder::default();
    }

    #[test]
    fn builder_default_base_url_is_openai_api() {
        // arrange + act
        let client = OpenAIChatCompletionsLlmClient::builder()
            .api_key("k")
            .build();

        // assert
        assert_eq!(DEFAULT_BASE_URL, client.base_url);
    }

    #[test]
    fn builder_with_base_url_override_uses_custom() {
        // arrange + act
        let client = OpenAIChatCompletionsLlmClient::builder()
            .api_key("k")
            .base_url("http://localhost:1234")
            .build();

        // assert
        assert_eq!("http://localhost:1234", client.base_url);
    }

    #[test]
    fn builder_with_http_client_override_uses_custom_client() {
        // arrange — 사용자가 timeout / proxy / TLS 설정을 override 한
        // reqwest::Client 의 진입 회귀.
        let custom = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(7))
            .build()
            .expect("reqwest client build");

        // act
        let client = OpenAIChatCompletionsLlmClient::builder()
            .api_key("k")
            .http_client(custom)
            .build();

        // assert — build 성공 + base_url default 유지.
        assert_eq!(DEFAULT_BASE_URL, client.base_url);
    }

    #[test]
    fn chat_completions_url_appends_v1_chat_completions_path() {
        // arrange + act
        let url = chat_completions_url("https://api.openai.com");

        // assert
        assert_eq!("https://api.openai.com/v1/chat/completions", url);
    }

    #[test]
    fn chat_completions_url_uses_custom_base_url() {
        // arrange + act — mock server / proxy 시나리오.
        let url = chat_completions_url("http://127.0.0.1:1234");

        // assert
        assert_eq!("http://127.0.0.1:1234/v1/chat/completions", url);
    }

    #[test]
    fn parse_sse_event_recognizes_done_sentinel_before_json_parse() {
        // arrange — `data: [DONE]` 의 raw event. JSON parse 거치면 fail.
        let event = eventsource_stream::Event {
            event: String::new(),
            data: "[DONE]".to_string(),
            id: String::new(),
            retry: None,
        };

        // act
        let parsed = parse_sse_event(Ok(event)).expect("done sentinel parse");

        // assert — `StreamEvent::Done` 으로 변환 (inner JSON parse 거치지
        // 않음).
        assert_eq!(wire::StreamEvent::Done, parsed);
    }
}
