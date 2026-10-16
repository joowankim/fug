//! `OpenAIResponsesLlmClient` + Builder typestate + `impl LlmClient`.
//!
//! ground-truth § 4 외부 의존 격리 — reqwest 의 사용처 (openai 한정).
//! § 5 latency-transparent — SSE 첫 chunk 도착 즉시 yield, cancel 우선
//! polling. § 6 errors-as-data — HTTP 4xx/5xx / transport / SSE parse 실패
//! 모두 `LlmError::Transport` 데이터화. § 2 타입으로 invariant 강제 —
//! `NoApiKey` → `WithApiKey` typestate 가 api_key 미설정 build 호출을
//! *컴파일 에러* 화.
//!
//! 책임 3 분리 (FUG-129):
//! - [`builder`] — 인증 typestate (`NoApiKey` / `WithApiKey` / `WithOauth`)
//!   + Builder 흐름 + compile_fail doctest.
//! - [`send`] — HTTP 요청 합성 + Codex backend 헤더 + SSE 처리 + URL 분기.
//! - 본 mod root — Client struct + Debug 마스킹 + `LlmClient` trait 결합점.

use std::fmt;

use async_trait::async_trait;
use fug_kernel::{LlmClient, LlmError, LlmStreamEvent};
use fug_types::LlmRequest;
use futures::stream::BoxStream;
use tokio_util::sync::CancellationToken;

use crate::openai::auth::OpenAiAuthMode;

use super::request;

mod builder;
mod send;

pub use builder::{NoApiKey, OpenAIResponsesLlmClientBuilder, WithApiKey};
// `WithOauth` 경로 보존 — 원본 `client.rs` 의 `pub struct WithOauth` 정합.
// responses/mod.rs 는 미재노출. 외부 `responses::client::WithOauth` 접근 유지.
// `#[allow]` 는 crate 안 미사용 dead-end 경고 억제.
#[allow(unused_imports)]
pub use builder::WithOauth;

/// OpenAI Responses API 의 `LlmClient` 구현. text streaming + function
/// calling + reasoning items round-trip (γ path) 지원 (M1 minimal).
/// 멀티모달 / Chat Completions / GPT family 호환 / structured output 은
/// 후속 task.
///
/// `api_key` 는 private field — 외부 노출 0. `Debug` impl 이 api_key 를
/// `"***"` 마스킹 → panic backtrace / log / `format!("{:?}", ...)` 어디
/// 서도 노출 안 됨.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_llm::openai::OpenAIResponsesLlmClient;
///
/// let client = OpenAIResponsesLlmClient::builder()
///     .api_key("sk-...")
///     .build();
/// # let _ = client;
/// ```
pub struct OpenAIResponsesLlmClient {
    pub(super) auth_mode: OpenAiAuthMode,
    pub(super) base_url: String,
    pub(super) http_client: reqwest::Client,
}

impl OpenAIResponsesLlmClient {
    /// 빌더 진입점. `NoApiKey` 상태에서 시작.
    pub fn builder() -> OpenAIResponsesLlmClientBuilder<NoApiKey> {
        OpenAIResponsesLlmClientBuilder::new()
    }

    /// 본 client 가 ChatGPT subscription `Oauth` 모드인지 (FUG-138).
    /// `false` = `ApiKey` 모드 (`OPENAI_API_KEY` Bearer token).
    ///
    /// 사용처 = *test / 진단 자리 한정*. production 의 LLM 호출 분기는
    /// `send_request` 안 `auth_mode.resolve_token()` 위임이라 외부 caller 가
    /// 본 method 로 production logic 분기 자리 부재. 외부 application 의
    /// 진단 로그 / test 의 variant 확인 명제 자리.
    pub fn is_oauth_mode(&self) -> bool {
        matches!(self.auth_mode, OpenAiAuthMode::Oauth { .. })
    }
}

impl fmt::Debug for OpenAIResponsesLlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // auth_mode 의 Debug impl 이 ApiKey / Oauth 둘 다 token 마스킹.
        f.debug_struct("OpenAIResponsesLlmClient")
            .field("auth_mode", &self.auth_mode)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl LlmClient for OpenAIResponsesLlmClient {
    /// 3 단계 outline:
    /// 1. `request::build` — LlmRequest → wire body + model. LlmContent::
    ///    ReasoningContext { OpenAI, .. } 는 마지막 user msg 직전에
    ///    `InputItem::Reasoning` 으로 재구성 (FUG-111).
    /// 2. `Self::send_request` — POST + status 검사. 4xx/5xx 는 Err.
    /// 3. `sse_event_stream` — SSE event → LlmStreamEvent + cancel 우선 polling.
    ///    reasoning items 는 *별 ReasoningTraceChunk + ReasoningContextChunk*
    ///    로 외부 표면화 → transcript = source of truth (FUG-111, client store
    ///    폐기).
    async fn stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: &'a CancellationToken,
    ) -> BoxStream<'a, Result<LlmStreamEvent, LlmError>> {
        let built = match request::build(req) {
            Ok(b) => b,
            Err(e) => return send::single_err_stream(LlmError::Transport { msg: e.to_string() }),
        };

        let response = match self.send_request(&built).await {
            Ok(r) => r,
            Err(err) => return send::single_err_stream(err),
        };
        send::sse_event_stream(response, cancel.clone())
    }
}

#[cfg(test)]
mod tests {
    use crate::openai::responses::client::send::DEFAULT_BASE_URL;

    use super::*;

    #[test]
    fn debug_impl_masks_api_key() {
        // arrange
        let client = OpenAIResponsesLlmClient::builder().api_key("sk-SECRET12345").build();

        // act
        let debug_str = format!("{client:?}");

        // assert — api_key value 노출 0, 마스킹 표시 존재.
        assert!(!debug_str.contains("SECRET"));
        assert!(!debug_str.contains("sk-"));
        assert!(debug_str.contains("***"));
        assert!(debug_str.contains(DEFAULT_BASE_URL));
    }

    #[test]
    fn is_oauth_mode_returns_false_for_api_key_variant() {
        // FUG-138 — ApiKey builder 경로 → ApiKey variant → is_oauth_mode() = false.

        // arrange + act
        let client = OpenAIResponsesLlmClient::builder().api_key("sk-test").build();

        // assert
        assert!(!client.is_oauth_mode(), "ApiKey mode 자리 false 기대");
    }

    #[test]
    fn is_oauth_mode_returns_true_for_oauth_variant() {
        // FUG-138 — Oauth builder 경로 → Oauth variant → is_oauth_mode() = true.
        // tempfile 의 정상 schema auth.json — JWT payload exp 미래 (2027) 라
        // 자동 refresh 분기 진입 0.

        // arrange — JWT base64url:
        //   header  = {"alg":"none"} → eyJhbGciOiJub25lIn0
        //   payload = {"exp":1799999999} → eyJleHAiOjE3OTk5OTk5OTl9
        //   sig     = "sig" → c2ln
        let access_jwt = "eyJhbGciOiJub25lIn0.eyJleHAiOjE3OTk5OTk5OTl9.c2ln";
        let auth_text = format!(
            r#"{{
              "tokens": {{
                "access_token": "{access_jwt}",
                "refresh_token": "rt-test",
                "account_id": "acc-test"
              }},
              "last_refresh": "2026-06-08T00:00:00Z"
            }}"#
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, auth_text).expect("write auth.json");

        // act
        let client = OpenAIResponsesLlmClient::builder()
            .oauth(auth_path)
            .expect("정상 file → Oauth typestate")
            .build();

        // assert
        assert!(client.is_oauth_mode(), "Oauth mode 자리 true 기대");
    }
}
