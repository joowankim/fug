//! `GeminiLlmClient` + `impl LlmClient` — Gemini provider 의 외부 API
//! entrypoint.
//!
//! ground-truth § 4 외부 의존 격리 — reqwest 의 *유일한* 사용처 (gemini
//! 모듈 안). § 5 latency-transparent — SSE 첫 chunk 도착 즉시 yield, cancel
//! 우선 polling. § 6 errors-as-data — HTTP 4xx/5xx / transport / SSE
//! parse 실패 모두 `LlmError::Transport` 데이터화. § 2 타입으로
//! invariant 강제 — `NoApiKey` → `WithApiKey` typestate 가 api_key
//! 미설정 build 호출을 *컴파일 에러* 화.
//!
//! # 책임 분리 (FUG-120)
//!
//! - 본 모듈 — `GeminiLlmClient` struct + `Debug` impl + `impl LlmClient` +
//!   `send_request` (외부 API entrypoint).
//! - [`builder`] — `NoApiKey` / `WithApiKey` typestate + builder impl
//!   (compile-time invariant).
//! - [`transport`] — SSE / HTTP / error 변환 helpers (순수 함수).

mod builder;
mod transport;

#[cfg(test)]
mod tests;

use std::fmt;

use async_trait::async_trait;
use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmRequest;
use futures::stream::BoxStream;
use tokio_util::sync::CancellationToken;

use crate::gemini::request;

pub use builder::{GeminiLlmClientBuilder, NoApiKey, WithApiKey};
use transport::{format_http_error, print_warnings, single_err_stream, sse_event_stream, stream_url};

/// Google AI Studio API 의 default base URL.
pub(super) const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// Google AI Studio API 의 `LlmClient` 구현. streaming + function calling
/// 지원 (M1 minimal). Vertex AI / multimodal / structured output 은 후속
/// task.
///
/// `api_key` 는 private field — 외부 노출 0. `Debug` impl 이 api_key 를
/// `"***"` 마스킹 → panic backtrace / log / `format!("{:?}", ...)` 어디
/// 서도 노출 안 됨.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::gemini::GeminiLlmClient;
///
/// let client = GeminiLlmClient::builder()
///     .api_key("AIza...")
///     .build();
/// # let _ = client;
/// ```
pub struct GeminiLlmClient {
    api_key: String,
    base_url: String,
    http_client: reqwest::Client,
}

impl GeminiLlmClient {
    /// 빌더 진입점. `NoApiKey` 상태에서 시작.
    pub fn builder() -> GeminiLlmClientBuilder<NoApiKey> {
        GeminiLlmClientBuilder::new()
    }

    /// Builder 의 `build()` 가 호출하는 private constructor. sub-module
    /// (`builder.rs`) 이 본 struct 의 private field 에 직접 접근할 수
    /// 없으므로 entrypoint 한 곳을 명시적으로 노출.
    pub(super) fn from_builder_parts(
        api_key: String,
        base_url: String,
        http_client: reqwest::Client,
    ) -> Self {
        Self {
            api_key,
            base_url,
            http_client,
        }
    }
}

impl fmt::Debug for GeminiLlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeminiLlmClient")
            .field("api_key", &"***")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl LlmClient for GeminiLlmClient {
    /// 3 단계 outline:
    /// 1. `request::build` — LlmRequest → wire body + model + warnings.
    ///    LlmContent::ReasoningContext { Gemini, .. } 는 peek-ahead 매핑으로 직전
    ///    Text/FunctionCall part 의 thought_signature 필드에 동봉 (FUG-110).
    /// 2. `print_warnings` — schema 호환 fallback (D9) 의 stderr 출력.
    /// 3. `Self::send_request` — POST + status 검사. 4xx/5xx 는 Err.
    /// 4. `sse_event_stream` — SSE chunk → LlmStreamEvent + cancel 우선 polling.
    ///    thoughtSignature 는 *별 ReasoningContextChunk* 로 외부 표면화 →
    ///    transcript 가 source of truth (client store 폐기, FUG-110).
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let built = match request::build(req) {
            Ok(b) => b,
            Err(e) => return single_err_stream(LlmError::Transport { msg: e.to_string() }),
        };
        print_warnings(&built.warnings);

        let response = match self.send_request(&built).await {
            Ok(r) => r,
            Err(err) => return single_err_stream(err),
        };
        sse_event_stream(response, cancel.clone())
    }
}

impl GeminiLlmClient {
    /// POST + Auth header + 본문 직렬화 + status 검사. 2xx 면 response
    /// 그대로, non-2xx 면 body 를 읽어 Google API error envelope 파싱
    /// (실패 시 raw body fallback) → `LlmError::Transport`.
    async fn send_request(
        &self,
        built: &request::BuiltRequest,
    ) -> Result<reqwest::Response, LlmError> {
        let url = stream_url(&self.base_url, &built.model);
        let response = self
            .http_client
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .header("content-type", "application/json")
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
