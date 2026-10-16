//! `OpenAiAuthMode` — fug-chat-cli 가 사용하는 외부 진입 API.
//!
//! 정적 `ApiKey` 또는 ChatGPT subscription `Oauth` 둘 중 하나. `Debug` impl
//! 의 token 마스킹 (FUG-104) 정합 — log / panic backtrace 노출 0.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::RwLock;

use super::AuthError;
use super::endpoints::TOKEN_ENDPOINT;
use super::refresh::resolve_oauth_token;
use super::schema::{CachedToken, build_cached_token_from_text};

/// OpenAI adapter 의 인증 모드 — 정적 `ApiKey` 또는 ChatGPT subscription
/// `Oauth`. [`OpenAIResponsesLlmClientBuilder::auth_mode`] 의 입력.
///
/// `ApiKey` 는 `OPENAI_API_KEY` 또는 `--api-key` flag 흐름 — base URL
/// 사용자 override 자유 (기본 `api.openai.com`). `Oauth` 는 `~/.codex/auth.json`
/// token 빌려쓰기 — base URL 을 Codex backend (`chatgpt.com/backend-api/codex`)
/// 로 자동 강제 (builder typestate 합류 사이클에서).
#[derive(Clone)]
pub enum OpenAiAuthMode {
    /// 정적 Bearer token. fug-chat-cli setup 의 `resolve_api_key` 결과 입력.
    ApiKey {
        /// raw API key. `Debug` impl 마스킹 — log / panic backtrace 노출 0.
        token: String,
    },
    /// ChatGPT subscription token — `~/.codex/auth.json` 빌려쓰기 + 메모리
    /// cache. `auth_path` 는 refresh 시점에 file 재진입을 위한 보관 자료.
    /// `cache` 는 concurrent request 가 공유 — 다음 사이클의 refresh 흐름이
    /// write lock 으로 1회만 갱신.
    Oauth {
        /// `~/.codex/auth.json` 경로.
        auth_path: PathBuf,
        /// 메모리 cache — read lock 으로 즉시 access_token 추출, refresh 시
        /// write lock.
        cache: Arc<RwLock<CachedToken>>,
    },
}

impl OpenAiAuthMode {
    /// `~/.codex/auth.json` 파일을 읽어 `Oauth` variant 합성. fug-chat-cli
    /// 의 `OPENAI_AUTH_MODE=oauth` 분기에서 진입점.
    ///
    /// # Errors
    ///
    /// - file I/O 실패 (NotFound / EACCES) → [`AuthError::Read`].
    /// - JSON parse / schema 필드 부재 / JWT exp claim 디코드 실패 →
    ///   [`AuthError::Schema`].
    pub fn oauth_from_codex_auth(auth_path: PathBuf) -> Result<Self, AuthError> {
        let text = std::fs::read_to_string(&auth_path)
            .map_err(|e| AuthError::Read(format!("{}: {e}", auth_path.display())))?;
        let cached = build_cached_token_from_text(&text)?;
        Ok(Self::Oauth {
            auth_path,
            cache: Arc::new(RwLock::new(cached)),
        })
    }

    /// Oauth mode 의 `account_id` 추출 — Codex backend 가 요구하는
    /// `chatgpt-account-id` 헤더 자료 (FUG-127 D7). ApiKey mode 는 `None`.
    pub async fn oauth_account_id(&self) -> Option<String> {
        match self {
            Self::ApiKey { .. } => None,
            Self::Oauth { cache, .. } => Some(cache.read().await.account_id.clone()),
        }
    }

    /// 현 시점의 Bearer token 추출. `ApiKey` 는 즉시 clone, `Oauth` 는
    /// expiry-based 분기 — 충분히 미래면 read lock + clone, 임박 시 write
    /// lock + refresh + cache 갱신.
    ///
    /// concurrent request 들 중 refresh 는 write lock 으로 1회만 — 다른
    /// 요청들은 갱신된 token 을 곧장 사용 (double-check 패턴).
    ///
    /// `http_client` 는 호출자 (보통 `OpenAIResponsesLlmClient::send_request`)
    /// 가 보유한 `reqwest::Client` 전달 — `OpenAiAuthMode` 자체는 HTTP client
    /// 보유 부재 (test fixture 단순화 + reuse 정합).
    pub async fn resolve_token(
        &self,
        http_client: &reqwest::Client,
    ) -> Result<String, AuthError> {
        match self {
            Self::ApiKey { token } => Ok(token.clone()),
            Self::Oauth { cache, .. } => {
                resolve_oauth_token(cache, http_client, TOKEN_ENDPOINT).await
            }
        }
    }
}

/// `Debug` impl 의 마스킹 — 모든 variant 의 token 필드를 `"***"` 로 가린다.
/// `OpenAIResponsesLlmClient::Debug` 의 마스킹 정책 (FUG-104) 정합.
impl fmt::Debug for OpenAiAuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiKey { .. } => f
                .debug_struct("ApiKey")
                .field("token", &"***")
                .finish(),
            Self::Oauth { auth_path, .. } => f
                .debug_struct("Oauth")
                .field("auth_path", auth_path)
                .field("cache", &"<RwLock<CachedToken { token: ***, refresh: *** }>>")
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use tokio::sync::RwLock;

    use crate::openai::auth::schema::CachedToken;
    use crate::openai::auth::test_helpers::dummy_jwt_with_exp;

    use super::*;

    #[tokio::test]
    async fn api_key_mode_resolves_static_token() {
        // arrange
        let mode = OpenAiAuthMode::ApiKey {
            token: "sk-test-12345".into(),
        };
        let http = reqwest::Client::new();

        // act — ApiKey 흐름은 http_client 미사용 (인자 전달만).
        let resolved = mode.resolve_token(&http).await.expect("ApiKey 정상");

        // assert
        assert_eq!("sk-test-12345", resolved);
    }

    #[test]
    fn oauth_from_codex_auth_reads_file_and_builds_cache() {
        // arrange — tempfile 안 정상 auth.json + JWT exp 박힌 access_token.
        let exp_seconds = 1_767_225_600;
        let access_jwt = dummy_jwt_with_exp(exp_seconds);
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");
        std::fs::write(
            &auth_path,
            format!(
                r#"{{
                  "tokens": {{
                    "access_token": "{access_jwt}",
                    "refresh_token": "rt-abc",
                    "account_id": "acc-7"
                  }},
                  "last_refresh": "2026-06-08T00:00:00Z"
                }}"#
            ),
        )
        .expect("write auth.json");

        // act
        let mode = OpenAiAuthMode::oauth_from_codex_auth(auth_path.clone())
            .expect("정상 file → Oauth");

        // assert — variant + auth_path 보존.
        match mode {
            OpenAiAuthMode::Oauth { auth_path: ap, .. } => assert_eq!(auth_path, ap),
            OpenAiAuthMode::ApiKey { .. } => panic!("Oauth variant 기대"),
        }
    }

    #[test]
    fn oauth_from_codex_auth_returns_read_error_on_missing_file() {
        // arrange — 존재하지 않는 path.
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("missing.json");

        // act
        let err = OpenAiAuthMode::oauth_from_codex_auth(auth_path)
            .expect_err("부재 file → Read error");

        // assert
        assert!(matches!(err, AuthError::Read(_)));
    }

    #[tokio::test]
    async fn oauth_account_id_returns_cached_value_for_oauth_mode() {
        // arrange
        let cache = Arc::new(RwLock::new(CachedToken {
            access_token: "a".into(),
            refresh_token: "r".into(),
            account_id: "acc-42".into(),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
        }));
        let mode = OpenAiAuthMode::Oauth {
            auth_path: PathBuf::from("/tmp/auth.json"),
            cache,
        };

        // act
        let id = mode.oauth_account_id().await;

        // assert
        assert_eq!(Some("acc-42".to_string()), id);
    }

    #[tokio::test]
    async fn oauth_account_id_returns_none_for_api_key_mode() {
        // arrange
        let mode = OpenAiAuthMode::ApiKey {
            token: "sk-...".into(),
        };

        // act + assert
        assert!(mode.oauth_account_id().await.is_none());
    }

    #[tokio::test]
    async fn oauth_mode_resolves_cached_access_token_when_far_from_expiry() {
        // arrange — expires_at 가 충분히 미래 → refresh 분기 부재, cache hit.
        let cache = Arc::new(RwLock::new(CachedToken {
            access_token: "cached-access-token".into(),
            refresh_token: "rt-zzz".into(),
            account_id: "acc-9".into(),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
        }));
        let mode = OpenAiAuthMode::Oauth {
            auth_path: PathBuf::from("/tmp/auth.json"),
            cache,
        };
        let http = reqwest::Client::new();

        // act
        let resolved = mode.resolve_token(&http).await.expect("Oauth cache hit");

        // assert — cache 안 token 그대로 (refresh 진행 0).
        assert_eq!("cached-access-token", resolved);
    }

    #[test]
    fn oauth_mode_debug_masks_token_fields_but_keeps_auth_path() {
        // arrange
        let cache = Arc::new(RwLock::new(CachedToken {
            access_token: "SECRET-access".into(),
            refresh_token: "SECRET-refresh".into(),
            account_id: "acc-1".into(),
            expires_at: UNIX_EPOCH,
        }));
        let mode = OpenAiAuthMode::Oauth {
            auth_path: PathBuf::from("/home/user/.codex/auth.json"),
            cache,
        };

        // act
        let debug_str = format!("{mode:?}");

        // assert — token 노출 0, auth_path 보존, ***.
        assert!(!debug_str.contains("SECRET"));
        assert!(debug_str.contains("***"));
        assert!(debug_str.contains("auth.json"));
        assert!(debug_str.contains("Oauth"));
    }

    #[test]
    fn api_key_mode_debug_masks_raw_token() {
        // arrange
        let mode = OpenAiAuthMode::ApiKey {
            token: "sk-SECRET-token-xyz".into(),
        };

        // act
        let debug_str = format!("{mode:?}");

        // assert — raw token 노출 0, 마스킹 표시 존재.
        assert!(!debug_str.contains("SECRET"));
        assert!(!debug_str.contains("sk-"));
        assert!(debug_str.contains("***"));
        assert!(debug_str.contains("ApiKey"));
    }
}
