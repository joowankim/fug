//! HTTP 요청 합성 + Codex backend 헤더 + SSE 처리 + URL 분기.
//!
//! `OpenAIResponsesLlmClient::send_request` + `apply_oauth_headers` 의
//! sibling impl block. SSE byte stream → `LlmStreamEvent` 변환 + cancel
//! 우선 polling 도 본 모듈 책임.

use async_stream::stream;
use fug_kernel::{LlmError, LlmStreamEvent};
use futures::stream::{BoxStream, StreamExt};
use tokio_util::sync::CancellationToken;
use eventsource_stream::Eventsource;

use crate::openai::auth::OpenAiAuthMode;
use crate::openai::error::format_http_error;
use crate::openai::responses::{request, stream as sse, wire};

use super::OpenAIResponsesLlmClient;

/// OpenAI Platform API 의 default base URL (ApiKey mode).
pub(super) const DEFAULT_BASE_URL: &str = "https://api.openai.com";
/// API version path — OpenAI Platform API 는 URL path versioning.
const API_VERSION_PATH: &str = "/v1";
/// ChatGPT subscription OAuth 진입 시 사용하는 Codex backend base URL (FUG-127).
/// `Oauth` typestate 의 `build()` 가 자동 강제 — 사용자 override 차단.
pub(super) const CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

impl OpenAIResponsesLlmClient {
    /// POST + Auth header + 본문 직렬화 + status 검사. 2xx 는 response
    /// 그대로, non-2xx 는 body 를 읽어 OpenAI API error envelope 파싱
    /// (실패 시 raw body fallback) → `LlmError::Transport`.
    pub(super) async fn send_request(
        &self,
        built: &request::BuiltRequest,
    ) -> Result<reqwest::Response, LlmError> {
        let token = self
            .auth_mode
            .resolve_token(&self.http_client)
            .await
            .map_err(|e| LlmError::Transport {
                msg: format!("auth: {e}"),
            })?;
        let is_oauth = matches!(self.auth_mode, OpenAiAuthMode::Oauth { .. });
        let url = build_responses_url(&self.base_url, is_oauth);
        let request = self
            .http_client
            .post(&url)
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream");
        let request = self.apply_oauth_headers(request, is_oauth).await?;
        let response = request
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

    /// Codex backend 가 요구하는 4 추가 헤더 부착 (FUG-127 D7). `is_oauth=false`
    /// 인 경우에는 request 그대로 통과. originator 는 codex CLI 식별자 그대로
    /// — 구현 시점에 OpenAI 측 차단 위험 평가 후 fug 식별자 갱신 가능.
    async fn apply_oauth_headers(
        &self,
        request: reqwest::RequestBuilder,
        is_oauth: bool,
    ) -> Result<reqwest::RequestBuilder, LlmError> {
        if !is_oauth {
            return Ok(request);
        }
        let account_id =
            self.auth_mode
                .oauth_account_id()
                .await
                .ok_or_else(|| LlmError::Transport {
                    msg: "Oauth account_id 부재 (invariant 위반)".into(),
                })?;
        Ok(request
            .header("OpenAI-Beta", "responses=experimental")
            .header("originator", "codex_cli_rs")
            .header("chatgpt-account-id", account_id)
            .header("User-Agent", concat!("fug-llm/", env!("CARGO_PKG_VERSION"))))
    }
}

/// 단일 `Err` 만 yield 후 종료하는 stream — request build 실패 / HTTP
/// 실패 / status non-2xx 의 공통 경로.
pub(super) fn single_err_stream<'a>(
    err: LlmError,
) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
    Box::pin(futures::stream::once(async move { Err(err) }))
}

/// SSE byte stream → `LlmStreamEvent` BoxStream. cancel arm 가 우선
/// (biased select) — 응답 대기 중에도 cancel 즉시 반응. SSE byte parse 실패
/// 또는 inner JSON parse 실패 시 `LlmError::Transport` yield 후 종료.
/// `sse::translate` 의 Vec yield 처리 — 각 element 가 한 LlmStreamEvent.
///
/// FUG-111 — reasoning items 는 *별 ReasoningTraceChunk + ReasoningContextChunk*
/// 로 외부 표면화 (`stream::on_output_item_done`). 옛 client store swap 흐름은
/// 폐기 — transcript 가 source of truth.
pub(super) fn sse_event_stream<'a>(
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

/// 한 SSE event byte stream 항목 → `wire::StreamEvent`. SSE frame 자체의
/// byte/utf-8 parse 실패와 inner JSON parse 실패를 별 메시지로 표시 (디버깅
/// 에 자연스러움).
fn parse_sse_event(
    item: Result<eventsource_stream::Event, eventsource_stream::EventStreamError<reqwest::Error>>,
) -> Result<wire::StreamEvent, LlmError> {
    let event = item.map_err(|e| LlmError::Transport {
        msg: format!("openai sse parse: {e}"),
    })?;
    serde_json::from_str(&event.data).map_err(|e| LlmError::Transport {
        msg: format!("openai sse json parse: {e}"),
    })
}

/// `{base}/v1/responses` 조립. Gemini 와 달리 model 은 URL 이 아니라
/// body 안 동봉.
fn responses_url(base_url: &str) -> String {
    format!("{base_url}{API_VERSION_PATH}/responses")
}

/// auth mode 별 endpoint path 분기 (FUG-127 D7).
/// - ApiKey: `{base}/v1/responses` (OpenAI Platform API).
/// - Oauth: `{base}/responses` (Codex backend — `/v1` path 없음).
fn build_responses_url(base_url: &str, is_oauth: bool) -> String {
    if is_oauth {
        format!("{base_url}/responses")
    } else {
        responses_url(base_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_url_appends_v1_responses_path() {
        // arrange + act
        let url = responses_url("https://api.openai.com");

        // assert
        assert_eq!("https://api.openai.com/v1/responses", url);
    }

    #[test]
    fn responses_url_uses_custom_base_url() {
        // arrange + act — mock server / proxy 시나리오.
        let url = responses_url("http://127.0.0.1:1234");

        // assert
        assert_eq!("http://127.0.0.1:1234/v1/responses", url);
    }

    #[test]
    fn build_responses_url_api_key_appends_v1_path() {
        // FUG-127 — ApiKey mode 는 기존 /v1/responses 경로 보존.
        let url = build_responses_url("https://api.openai.com", false);

        assert_eq!("https://api.openai.com/v1/responses", url);
    }

    #[test]
    fn build_responses_url_oauth_omits_v1_segment() {
        // FUG-127 D7 — Codex backend 는 `/v1` 없는 경로.
        let url = build_responses_url("https://chatgpt.com/backend-api/codex", true);

        assert_eq!("https://chatgpt.com/backend-api/codex/responses", url);
    }
}
