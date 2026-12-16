//! `AnthropicLlmClient` + Builder typestate + `impl LlmClient`.
//!
//! ground-truth § 4 외부 의존 격리 — reqwest 의 *유일한* 사용처. § 5
//! latency-transparent — SSE 첫 frame 도착 즉시 yield, cancel 우선
//! polling. § 6 errors-as-data — HTTP 4xx/5xx / transport / SSE parse
//! 실패 모두 `LlmError::Transport` 데이터화. § 2 타입으로 invariant
//! 강제 — `NoApiKey` → `WithApiKey` typestate 가 api_key 미설정 build
//! 호출을 *컴파일 에러* 화.

use std::fmt;

use async_stream::stream;
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmRequest;
use futures::stream::{BoxStream, StreamExt};
use reqwest::StatusCode;
use tokio_util::sync::CancellationToken;

use super::{request, stream as sse, wire};

/// Anthropic Messages API 의 default base URL.
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
/// `/v1/messages` 엔드포인트 — Messages API 의 유일한 진입점 (본 adapter
/// 시점).
const MESSAGES_ENDPOINT: &str = "/v1/messages";
/// `anthropic-version` 헤더 — Anthropic API versioning. 본 adapter 가
/// 검증된 wire spec.
const ANTHROPIC_VERSION: &str = "2023-06-01";

// ─── Builder typestate ──────────────────────────────────────────────

/// api_key 미설정 marker — `AnthropicLlmClientBuilder<NoApiKey>` 상태
/// 에서는 `.build()` 메서드가 *컴파일 에러* (impl 자체 없음).
pub struct NoApiKey;

/// 자격 증명 설정 marker — `AnthropicLlmClientBuilder<WithApiKey>` 만
/// `.build()` 가능. `.api_key(...)` 또는 `.auth_token(...)` 둘 중 하나로 전이.
pub struct WithApiKey(Credential);

/// Messages API 에 보낼 자격 증명 종류.
///
/// - `ApiKey` — Console 에서 만든 API key. `x-api-key` 헤더.
/// - `AuthToken` — `ant auth login` 같은 OAuth sign-in 이 발급한 짧은 수명
///   access token. `Authorization: Bearer` 헤더 (Anthropic SDK 의
///   `ANTHROPIC_AUTH_TOKEN` 과 같은 뜻).
enum Credential {
    ApiKey(String),
    AuthToken(String),
}

/// `AnthropicLlmClient` 의 빌더 — typestate `A` 가 api_key 설정 여부를
/// 컴파일 강제. `.api_key(...)` 호출이 `NoApiKey` → `WithApiKey` 전이.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::anthropic::AnthropicLlmClient;
///
/// let client = AnthropicLlmClient::builder()
///     .api_key("sk-ant-...")
///     .build();
/// # let _ = client;
/// ```
///
/// # compile_fail — `NoApiKey` 상태에서 `.build()` 호출
///
/// ```compile_fail
/// use fug_llm::anthropic::AnthropicLlmClient;
///
/// // api_key 미설정 → `.build()` impl 부재 → 메서드 미존재 컴파일 에러.
/// let _client = AnthropicLlmClient::builder().build();
/// ```
#[must_use = "AnthropicLlmClientBuilder must be .build()-ed"]
pub struct AnthropicLlmClientBuilder<A = NoApiKey> {
    api_key: A,
    base_url: Option<String>,
    http_client: Option<reqwest::Client>,
}

impl Default for AnthropicLlmClientBuilder<NoApiKey> {
    fn default() -> Self {
        Self::new()
    }
}

impl AnthropicLlmClientBuilder<NoApiKey> {
    /// 새 빌더 생성 — `NoApiKey` 상태에서 시작. `.api_key(...)` 로 전이.
    pub fn new() -> Self {
        Self {
            api_key: NoApiKey,
            base_url: None,
            http_client: None,
        }
    }
}

impl<A> AnthropicLlmClientBuilder<A> {
    /// typestate 전이 — `A` 가 `WithApiKey` 로 교체된 새 빌더 반환.
    pub fn api_key(self, key: impl Into<String>) -> AnthropicLlmClientBuilder<WithApiKey> {
        self.credential(Credential::ApiKey(key.into()))
    }

    /// typestate 전이 — API key 대신 OAuth access token 을 `Authorization:
    /// Bearer` 헤더로 보낸다. `ant auth print-credentials --access-token` 의
    /// 출력이 그 예.
    pub fn auth_token(self, token: impl Into<String>) -> AnthropicLlmClientBuilder<WithApiKey> {
        self.credential(Credential::AuthToken(token.into()))
    }

    fn credential(self, credential: Credential) -> AnthropicLlmClientBuilder<WithApiKey> {
        AnthropicLlmClientBuilder {
            api_key: WithApiKey(credential),
            base_url: self.base_url,
            http_client: self.http_client,
        }
    }

    /// base URL override — 미설정 시 `https://api.anthropic.com`. proxy
    /// 또는 mock server 진입점 변경에 사용.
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

impl AnthropicLlmClientBuilder<WithApiKey> {
    /// `AnthropicLlmClient` 인스턴스 생성. `NoApiKey` 상태에선 본 메서드
    /// impl 자체가 없어 호출 시 *컴파일 에러*.
    pub fn build(self) -> AnthropicLlmClient {
        let base_url = self
            .base_url
            .unwrap_or_else(|| DEFAULT_BASE_URL.into());
        let messages_url = format!("{base_url}{MESSAGES_ENDPOINT}");
        AnthropicLlmClient {
            credential: self.api_key.0,
            base_url,
            messages_url,
            http_client: self.http_client.unwrap_or_default(),
        }
    }
}

// ─── Client ─────────────────────────────────────────────────────────

/// Anthropic Messages API 의 `LlmClient` 구현. streaming + extended
/// thinking + tool use 지원.
///
/// `api_key` 는 private field — 외부 노출 0. `Debug` impl 이 api_key 를
/// `"***"` 마스킹 → panic backtrace / log / `format!("{:?}", ...)` 어디
/// 서도 노출 안 됨.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::anthropic::AnthropicLlmClient;
///
/// let client = AnthropicLlmClient::builder()
///     .api_key("sk-ant-...")
///     .build();
/// # let _ = client;
/// ```
pub struct AnthropicLlmClient {
    credential: Credential,
    base_url: String,
    /// `base_url + MESSAGES_ENDPOINT` — build 시 1회 cache. per-request
    /// `format!` 회피.
    messages_url: String,
    http_client: reqwest::Client,
}

impl AnthropicLlmClient {
    /// 빌더 진입점. `NoApiKey` 상태에서 시작.
    pub fn builder() -> AnthropicLlmClientBuilder<NoApiKey> {
        AnthropicLlmClientBuilder::new()
    }
}

impl fmt::Debug for AnthropicLlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicLlmClient")
            .field("api_key", &"***")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl LlmClient for AnthropicLlmClient {
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let body = match request::build(req) {
            Ok(b) => b,
            Err(e) => return single_err_stream(LlmError::Transport { msg: e.to_string() }),
        };

        let request = self.http_client.post(&self.messages_url);
        let request = match &self.credential {
            Credential::ApiKey(key) => request.header("x-api-key", key),
            Credential::AuthToken(token) => request.bearer_auth(token),
        };
        let response = match request
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return single_err_stream(LlmError::Transport {
                    msg: format!("transport: {e}"),
                });
            }
        };

        let status = response.status();
        if !status.is_success() {
            let body_text = response.text().await.unwrap_or_default();
            return single_err_stream(LlmError::Transport {
                msg: format_http_error(status, &body_text),
            });
        }

        let cancel = cancel.clone();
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
                        let event = match item {
                            Ok(e) => e,
                            Err(e) => {
                                yield Err(LlmError::Transport {
                                    msg: format!("sse parse: {e}"),
                                });
                                return;
                            }
                        };
                        match process_sse_event(&mut state, event) {
                            SseStep::Skip => continue,
                            SseStep::Emit(result) => {
                                let is_err = result.is_err();
                                yield result;
                                if is_err { return; }
                            }
                        }
                    }
                }
            }
        })
    }
}

/// 단일 SSE event byte 의 *데이터 변환* 결과 — `LlmClient::stream` 의
/// loop body 가 outer yield/return 결정.
enum SseStep {
    /// yield 없음 (예: ping, content_block_stop 등 *translate 가 None 반환*).
    Skip,
    /// `Ok` 면 yield 후 계속, `Err` 면 yield 후 종료.
    Emit(Result<LlmStreamEvent, LlmError>),
}

/// SSE event 1개를 deserialize + translate 까지 처리. JSON parse 실패는
/// `LlmError::Transport` 데이터화 (§ 6 errors-as-data).
fn process_sse_event(
    state: &mut sse::StreamState,
    event: eventsource_stream::Event,
) -> SseStep {
    let parsed = match serde_json::from_str::<wire::MessageEvent>(&event.data) {
        Ok(p) => p,
        Err(e) => {
            return SseStep::Emit(Err(LlmError::Transport {
                msg: format!("sse json parse: {e}"),
            }));
        }
    };
    match sse::translate(state, parsed) {
        None => SseStep::Skip,
        Some(result) => SseStep::Emit(result),
    }
}

// ─── helpers ─────────────────────────────────────────────────────────

/// 단일 `Err` 만 yield 후 종료하는 stream — request build 실패 / HTTP
/// 실패 / status non-2xx 의 공통 경로.
fn single_err_stream<'a>(err: LlmError) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
    Box::pin(futures::stream::once(async move { Err(err) }))
}

/// HTTP 4xx/5xx response body 를 `LlmError::Transport.msg` 형식으로 변환.
/// Anthropic 의 `{type: "error", error: {type, message}}` 패턴 parse 시도,
/// 실패 시 raw body 그대로 임베드.
fn format_http_error(status: StatusCode, body: &str) -> String {
    match serde_json::from_str::<wire::ErrorResponse>(body) {
        Ok(parsed) => format!(
            "anthropic {}: {}: {}",
            status.as_u16(),
            parsed.error.error_type,
            parsed.error.message
        ),
        Err(_) => format!("anthropic {}: {}", status.as_u16(), body),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_impl_masks_api_key() {
        // arrange
        let client = AnthropicLlmClient::builder()
            .api_key("sk-ant-SECRET-12345")
            .build();

        // act
        let debug_str = format!("{client:?}");

        // assert — api_key value 노출 0, 마스킹 표시 존재.
        assert!(!debug_str.contains("SECRET"));
        assert!(!debug_str.contains("sk-ant"));
        assert!(debug_str.contains("***"));
        assert!(debug_str.contains(DEFAULT_BASE_URL));
    }

    #[test]
    fn debug_impl_masks_auth_token() {
        // arrange
        let client = AnthropicLlmClient::builder()
            .auth_token("sk-ant-oat01-SECRET-12345")
            .build();

        // act
        let debug_str = format!("{client:?}");

        // assert
        assert!(!debug_str.contains("SECRET"));
        assert!(debug_str.contains("***"));
    }

    #[test]
    fn builder_with_base_url_override_uses_custom() {
        // arrange + act
        let client = AnthropicLlmClient::builder()
            .api_key("k")
            .base_url("http://localhost:1234")
            .build();

        // assert
        assert_eq!("http://localhost:1234", client.base_url);
    }

    #[test]
    fn format_http_error_with_anthropic_error_body() {
        // arrange
        let body = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;

        // act
        let msg = format_http_error(StatusCode::UNAUTHORIZED, body);

        // assert
        assert!(msg.contains("anthropic 401"));
        assert!(msg.contains("authentication_error"));
        assert!(msg.contains("invalid x-api-key"));
    }

    #[test]
    fn format_http_error_with_unparseable_body_falls_back_to_raw() {
        // arrange
        let body = "Internal Server Error";

        // act
        let msg = format_http_error(StatusCode::INTERNAL_SERVER_ERROR, body);

        // assert
        assert!(msg.contains("anthropic 500"));
        assert!(msg.contains("Internal Server Error"));
    }
}
