//! HTTP + SSE + error 변환의 *순수 helper* — stateless. 호출자 (`mod.rs` 의
//! `impl LlmClient`) 가 조립.
//!
//! ground-truth § 5 latency-transparent — SSE 첫 chunk 도착 즉시 yield,
//! cancel 우선 polling. § 6 errors-as-data — 모든 4xx/5xx / transport / SSE
//! parse 실패를 `LlmError::Transport` 데이터화.

use async_stream::stream;
use eventsource_stream::Eventsource;
use fug_kernel::{LlmError, LlmStreamEvent};
use futures::stream::{BoxStream, StreamExt};
use reqwest::StatusCode;
use tokio_util::sync::CancellationToken;

use crate::gemini::{stream as sse, wire};

/// API 버전 path 표기 — Google API 는 URL path versioning. Vertex AI 는
/// 다른 base + path (별 task).
const API_VERSION_PATH: &str = "/v1beta";

/// 단일 `Err` 만 yield 후 종료하는 stream — request build 실패 / HTTP
/// 실패 / status non-2xx 의 공통 경로.
pub(super) fn single_err_stream<'a>(
    err: LlmError,
) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
    Box::pin(futures::stream::once(async move { Err(err) }))
}

/// schema 호환 fallback (D9) 의 stderr 출력.
pub(super) fn print_warnings(warnings: &[String]) {
    for w in warnings {
        eprintln!("warn: {w}");
    }
}

/// SSE byte stream → `LlmStreamEvent` BoxStream. cancel arm 가 우선
/// (biased select) — 응답 대기 중에도 cancel 즉시 반응. SSE byte parse 실패
/// 또는 inner JSON parse 실패 시 `LlmError::Transport` yield 후 종료.
/// `sse::translate` 의 Vec yield 형태 — 각 element 가 한 LlmStreamEvent.
///
/// FUG-110 — thoughtSignature 는 *별 ReasoningContextChunk* 로 외부 표면화
/// (`stream.rs` 의 `translate_part`). 옛 client store swap 흐름은 폐기 —
/// transcript 가 source of truth.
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
                    let chunk = match parse_sse_chunk(item) {
                        Ok(c) => c,
                        Err(err) => {
                            yield Err(err);
                            return;
                        }
                    };
                    for result in sse::translate(&mut state, chunk) {
                        let is_err = result.is_err();
                        yield result;
                        if is_err { return; }
                    }
                }
            }
        }
    })
}

/// 한 SSE event byte stream 항목 → `wire::GenerateContentResponse`.
/// SSE frame 자체의 byte/utf-8 parse 실패와 inner JSON parse 실패를 별 메시지로
/// 표시 (디버깅에 자연스럽다).
fn parse_sse_chunk(
    item: Result<eventsource_stream::Event, eventsource_stream::EventStreamError<reqwest::Error>>,
) -> Result<wire::GenerateContentResponse, LlmError> {
    let event = item.map_err(|e| LlmError::Transport {
        msg: format!("gemini sse parse: {e}"),
    })?;
    serde_json::from_str(&event.data).map_err(|e| LlmError::Transport {
        msg: format!("gemini sse json parse: {e}"),
    })
}

/// `{base}/v1beta/models/{model}:streamGenerateContent?alt=sse` 조립.
/// `?alt=sse` 가 누락되면 Gemini 가 단일 JSON array 반환 (D3 명시 함정) —
/// 본 helper 가 *항상* 부착.
pub(super) fn stream_url(base_url: &str, model: &str) -> String {
    format!("{base_url}{API_VERSION_PATH}/models/{model}:streamGenerateContent?alt=sse")
}

/// HTTP 4xx/5xx response body 를 `LlmError::Transport.msg` 형식으로 변환.
/// Google API 의 `{error: {code, message, status}}` 패턴 parse 시도,
/// 실패 시 raw body 그대로 임베드.
pub(super) fn format_http_error(status: StatusCode, body: &str) -> String {
    match serde_json::from_str::<wire::ErrorResponse>(body) {
        Ok(parsed) => {
            let google_status = if parsed.error.status.is_empty() {
                String::new()
            } else {
                format!(" {}", parsed.error.status)
            };
            format!(
                "gemini {}:{google_status} {}",
                status.as_u16(),
                parsed.error.message,
            )
        }
        Err(_) => format!("gemini {}: {}", status.as_u16(), body),
    }
}
