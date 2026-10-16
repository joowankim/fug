//! Builder typestate — `NoApiKey` → `WithApiKey` 전이로 *api_key 미설정 build*
//! 호출을 컴파일 에러 화. ground-truth § 2 (타입으로 invariant 강제) 정합.
//!
//! `NoApiKey` / `WithApiKey` marker struct + `GeminiLlmClientBuilder<A>` 의
//! 3 impl block (Default for NoApiKey, NoApiKey 의 new, generic A 의 전이
//! 함수, WithApiKey 의 build) 가 한 책임.

use crate::gemini::client::{GeminiLlmClient, DEFAULT_BASE_URL};

/// api_key 미설정 marker — `GeminiLlmClientBuilder<NoApiKey>` 상태에서는
/// `.build()` 메서드가 *컴파일 에러* (impl 자체 없음).
pub struct NoApiKey;

/// api_key 설정 marker — `GeminiLlmClientBuilder<WithApiKey>` 만
/// `.build()` 가능.
pub struct WithApiKey(String);

/// `GeminiLlmClient` 의 빌더 — typestate `A` 가 api_key 설정 여부를
/// 컴파일 강제. `.api_key(...)` 호출이 `NoApiKey` → `WithApiKey` 전이.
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
///
/// # compile_fail — `NoApiKey` 상태에서 `.build()` 호출
///
/// ```compile_fail
/// use fug_llm::gemini::GeminiLlmClient;
///
/// // api_key 미설정 → `.build()` impl 부재 → 메서드 미존재 컴파일 에러.
/// let _client = GeminiLlmClient::builder().build();
/// ```
#[must_use = "GeminiLlmClientBuilder must be .build()-ed"]
pub struct GeminiLlmClientBuilder<A = NoApiKey> {
    api_key: A,
    base_url: Option<String>,
    http_client: Option<reqwest::Client>,
}

impl Default for GeminiLlmClientBuilder<NoApiKey> {
    fn default() -> Self {
        Self::new()
    }
}

impl GeminiLlmClientBuilder<NoApiKey> {
    /// 새 빌더 생성 — `NoApiKey` 상태에서 시작. `.api_key(...)` 로 전이.
    pub fn new() -> Self {
        Self {
            api_key: NoApiKey,
            base_url: None,
            http_client: None,
        }
    }
}

impl<A> GeminiLlmClientBuilder<A> {
    /// typestate 전이 — `A` 가 `WithApiKey` 로 교체된 새 빌더 반환.
    pub fn api_key(self, key: impl Into<String>) -> GeminiLlmClientBuilder<WithApiKey> {
        GeminiLlmClientBuilder {
            api_key: WithApiKey(key.into()),
            base_url: self.base_url,
            http_client: self.http_client,
        }
    }

    /// base URL override — 미설정 시 `https://generativelanguage.googleapis.com`.
    /// proxy 또는 mock server 진입점 변경에 사용.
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

impl GeminiLlmClientBuilder<WithApiKey> {
    /// `GeminiLlmClient` 인스턴스 생성. `NoApiKey` 상태에선 본 메서드
    /// impl 자체가 없어 호출 시 *컴파일 에러*.
    pub fn build(self) -> GeminiLlmClient {
        let base_url = self.base_url.unwrap_or_else(|| DEFAULT_BASE_URL.into());
        GeminiLlmClient::from_builder_parts(
            self.api_key.0,
            base_url,
            self.http_client.unwrap_or_default(),
        )
    }
}
