//! Builder typestate (`NoApiKey` / `WithApiKey` / `WithOauth`) + 4 impl 블록.
//!
//! 타입 invariant — 인증 미설정 build 호출은 컴파일 차단 (`NoApiKey::build()`
//! impl 부재). FUG-127 D10 — `WithOauth` typestate 는 `.base_url(...)` impl
//! 부재 → Codex backend 자동 강제.

use std::path::PathBuf;

use crate::openai::auth::{AuthError, OpenAiAuthMode};

use super::send::{CODEX_BASE_URL, DEFAULT_BASE_URL};
use super::OpenAIResponsesLlmClient;

/// 인증 미설정 marker — `OpenAIResponsesLlmClientBuilder<NoApiKey>` 상태에서는
/// `.build()` 메서드가 *컴파일 에러* (impl 자체 없음).
pub struct NoApiKey;

/// ApiKey 설정 marker — `OpenAIResponsesLlmClientBuilder<WithApiKey>` 만
/// `.build()` 가능. base URL override 자유.
pub struct WithApiKey(String);

/// Oauth 설정 marker (FUG-127) — `OpenAIResponsesLlmClientBuilder<WithOauth>`
/// 만 `.build()` 가능. base URL 은 Codex backend 로 자동 강제 — typestate
/// 분리로 `.base_url(...)` 호출 *컴파일 차단*.
pub struct WithOauth(OpenAiAuthMode);

/// `OpenAIResponsesLlmClient` 의 빌더 — typestate `A` 가 인증 설정 여부를
/// 컴파일 강제. `.api_key(...)` → `WithApiKey`, `.oauth(...)` → `WithOauth`.
///
/// # 예시 — ApiKey 흐름
///
/// ```rust,no_run
/// use fug_llm::openai::OpenAIResponsesLlmClient;
///
/// let client = OpenAIResponsesLlmClient::builder()
///     .api_key("sk-...")
///     .build();
/// # let _ = client;
/// ```
///
/// # compile_fail — `NoApiKey` 상태에서 `.build()` 호출
///
/// ```compile_fail
/// use fug_llm::openai::OpenAIResponsesLlmClient;
///
/// // 인증 미설정 → `.build()` impl 부재 → 메서드 미존재 컴파일 에러.
/// let _client = OpenAIResponsesLlmClient::builder().build();
/// ```
///
/// # compile_fail — `Oauth` 상태에서 `.base_url(...)` 호출 (FUG-127 D10)
///
/// ```compile_fail
/// use fug_llm::openai::OpenAIResponsesLlmClient;
///
/// // Oauth typestate 는 .base_url(...) impl 자체 없음 → Codex backend 자동 강제.
/// let _client = OpenAIResponsesLlmClient::builder()
///     .oauth("/tmp/auth.json".into())
///     .unwrap()
///     .base_url("http://attacker.example/")  // 컴파일 차단
///     .build();
/// ```
#[must_use = "OpenAIResponsesLlmClientBuilder must be .build()-ed"]
pub struct OpenAIResponsesLlmClientBuilder<A = NoApiKey> {
    auth: A,
    base_url: Option<String>,
    http_client: Option<reqwest::Client>,
}

impl Default for OpenAIResponsesLlmClientBuilder<NoApiKey> {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenAIResponsesLlmClientBuilder<NoApiKey> {
    /// 새 빌더 생성 — `NoApiKey` 상태에서 시작. `.api_key(...)` 또는
    /// `.oauth(...)` 로 전이.
    pub fn new() -> Self {
        Self {
            auth: NoApiKey,
            base_url: None,
            http_client: None,
        }
    }

    /// base URL override — 미설정 시 `https://api.openai.com`. proxy 또는
    /// mock server 진입점 변경에 사용. `NoApiKey` 자리에서 호출 시 후속
    /// `.api_key(...)` 전이에도 보관 — `WithApiKey` 의 `.build()` 가 사용.
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }
}

impl<A> OpenAIResponsesLlmClientBuilder<A> {
    /// typestate 전이 — `A` 가 `WithApiKey` 로 교체된 새 빌더 반환.
    pub fn api_key(self, key: impl Into<String>) -> OpenAIResponsesLlmClientBuilder<WithApiKey> {
        OpenAIResponsesLlmClientBuilder {
            auth: WithApiKey(key.into()),
            base_url: self.base_url,
            http_client: self.http_client,
        }
    }

    /// typestate 전이 — `~/.codex/auth.json` 의 token 빌려 `WithOauth` 로
    /// 교체된 빌더 반환 (FUG-127). file read / schema 파싱 / JWT exp 디코드
    /// 실패 시 [`AuthError`] (호출자 측 `?` 로 합성).
    ///
    /// 본 메서드 진입 후 `.base_url(...)` 호출은 *컴파일 차단* — `WithOauth`
    /// typestate 에 `.base_url(...)` impl 부재 (D10).
    pub fn oauth(
        self,
        auth_path: PathBuf,
    ) -> Result<OpenAIResponsesLlmClientBuilder<WithOauth>, AuthError> {
        let mode = OpenAiAuthMode::oauth_from_codex_auth(auth_path)?;
        Ok(OpenAIResponsesLlmClientBuilder {
            auth: WithOauth(mode),
            base_url: self.base_url,
            http_client: self.http_client,
        })
    }

    /// reqwest `Client` override — 미설정 시 `reqwest::Client::new()`.
    /// 사용자가 timeout / proxy / TLS 설정 override 시 사용.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http_client = Some(client);
        self
    }
}

impl OpenAIResponsesLlmClientBuilder<WithApiKey> {
    /// base URL override — `NoApiKey` 자리의 `.base_url(...)` 정합 한 쪽.
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// `OpenAIResponsesLlmClient` 인스턴스 생성 (ApiKey mode).
    pub fn build(self) -> OpenAIResponsesLlmClient {
        let base_url = self.base_url.unwrap_or_else(|| DEFAULT_BASE_URL.into());
        OpenAIResponsesLlmClient {
            auth_mode: OpenAiAuthMode::ApiKey {
                token: self.auth.0,
            },
            base_url,
            http_client: self.http_client.unwrap_or_default(),
        }
    }
}

impl OpenAIResponsesLlmClientBuilder<WithOauth> {
    /// `OpenAIResponsesLlmClient` 인스턴스 생성 (Oauth mode). base URL 은
    /// `CODEX_BASE_URL` 자동 강제 — `NoApiKey` 자리에서 보관된 `base_url`
    /// 이 있어도 사용 (test escape hatch). 사용자 production 흐름은 보관
    /// 자리 부재라 `CODEX_BASE_URL` 진입.
    pub fn build(self) -> OpenAIResponsesLlmClient {
        let base_url = self.base_url.unwrap_or_else(|| CODEX_BASE_URL.into());
        OpenAIResponsesLlmClient {
            auth_mode: self.auth.0,
            base_url,
            http_client: self.http_client.unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::openai::responses::client::send::DEFAULT_BASE_URL;

    use super::*;

    #[test]
    fn builder_default_starts_with_no_api_key_state() {
        // arrange + act — 컴파일 가능 자체 확인 (Default::default 가 NoApiKey
        // 상태에서 시작).
        let _builder: OpenAIResponsesLlmClientBuilder<NoApiKey> = OpenAIResponsesLlmClientBuilder::default();
    }

    #[test]
    fn builder_default_base_url_is_openai_api() {
        // arrange + act
        let client = OpenAIResponsesLlmClient::builder().api_key("k").build();

        // assert
        assert_eq!(DEFAULT_BASE_URL, client.base_url);
    }

    #[test]
    fn builder_with_base_url_override_uses_custom() {
        // arrange + act
        let client = OpenAIResponsesLlmClient::builder()
            .api_key("k")
            .base_url("http://localhost:1234")
            .build();

        // assert
        assert_eq!("http://localhost:1234", client.base_url);
    }

    #[test]
    fn builder_with_http_client_override_uses_custom_client() {
        // arrange — 사용자가 timeout / proxy / TLS 설정을 override 한 reqwest::Client
        // 진입 회귀.
        let custom = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(7))
            .build()
            .expect("reqwest client build");

        // act
        let client = OpenAIResponsesLlmClient::builder()
            .api_key("k")
            .http_client(custom)
            .build();

        // assert — build 성공 + base_url default 유지.
        assert_eq!(DEFAULT_BASE_URL, client.base_url);
    }

    #[test]
    fn builder_oauth_typestate_build_uses_codex_base_url() {
        // FUG-127 D10 — Oauth typestate 의 .build() 가 CODEX_BASE_URL 자동 강제.
        // 이 test 는 *typestate 통과 path* 의 base_url 회귀 — escape hatch
        // (NoApiKey 단계의 .base_url(...)) 부재 시 강제 동작 확인.
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, well_formed_auth_json_text()).expect("write");

        let client = OpenAIResponsesLlmClient::builder()
            .oauth(auth_path)
            .expect("Oauth file read")
            .build();

        assert_eq!("https://chatgpt.com/backend-api/codex", client.base_url);
    }

    #[test]
    fn builder_oauth_typestate_preserves_base_url_from_no_api_key_stage() {
        // FUG-127 — NoApiKey 단계 .base_url(mock) → .oauth(...) → .build() 자리
        // wiremock test escape hatch. 보관된 base_url 이 build 시 사용.
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, well_formed_auth_json_text()).expect("write");

        let client = OpenAIResponsesLlmClient::builder()
            .base_url("http://127.0.0.1:9999")
            .oauth(auth_path)
            .expect("Oauth file read")
            .build();

        assert_eq!("http://127.0.0.1:9999", client.base_url);
    }

    fn well_formed_auth_json_text() -> String {
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        // 미래 exp (2027) — 자동 refresh 분기 진입 회피.
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":1799999999}"#);
        let sig = URL_SAFE_NO_PAD.encode(b"sig");
        let access = format!("{header}.{payload}.{sig}");
        format!(
            r#"{{
              "tokens": {{
                "access_token": "{access}",
                "refresh_token": "rt-test",
                "account_id": "acc-test"
              }},
              "last_refresh": "2026-06-08T00:00:00Z"
            }}"#
        )
    }
}
