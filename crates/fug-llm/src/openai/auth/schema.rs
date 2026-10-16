//! `~/.codex/auth.json` schema 파싱 + JWT exp claim 디코드.
//!
//! codex CLI 가 작성하는 schema 그대로 — `AuthJsonFile` / `AuthJsonTokens`.
//! fail-fast 정책 — 필수 필드 부재 / 타입 불일치는 silent fallback 없이 즉시
//! [`AuthError::Schema`] 로 데이터화.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use super::AuthError;

/// `~/.codex/auth.json` 의 token 부분 — codex CLI 가 작성하는 schema.
///
/// `last_refresh` + JWT exp claim 둘 중 한 쪽을 사용해 `access_token` 의
/// 만료 시점을 결정한다 (cache 안 보유).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct AuthJsonFile {
    pub(crate) tokens: AuthJsonTokens,
    #[serde(default)]
    pub(crate) last_refresh: Option<String>,
}

/// `tokens` nested object — access_token / refresh_token / account_id 셋이
/// 필수. id_token 은 OAuth flow 의 일부지만 Bearer 부착에는 미사용 → 선택.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct AuthJsonTokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    #[serde(default)]
    pub(crate) id_token: Option<String>,
    pub(crate) account_id: String,
}

/// 텍스트 → [`AuthJsonFile`]. fail-fast — 필수 필드 부재 / 타입 불일치 시
/// 즉시 [`AuthError::Schema`].
pub(crate) fn parse_auth_json(text: &str) -> Result<AuthJsonFile, AuthError> {
    serde_json::from_str(text).map_err(|e| AuthError::Schema(e.to_string()))
}

/// auth.json 의 token + JWT exp claim 디코드 결과를 메모리에 cache 한 자료.
/// cache hit 흐름 + 다음 사이클의 refresh 흐름 둘 다 이 자료를 통해 진입.
///
/// 외부 (fug-chat-cli) 는 본 struct 를 직접 다루지 않는다 — `OpenAiAuthMode::Oauth`
/// 의 `cache` field 가 `Arc<RwLock<CachedToken>>` 타입이라 외부 노출 — fields
/// 는 `pub(crate)` 로 *외부 직접 access 차단*. 외부 생성은 *factory 함수*
/// (다음 사이클 합류) 경유.
#[derive(Debug, Clone)]
pub struct CachedToken {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) account_id: String,
    pub(crate) expires_at: SystemTime,
}

/// auth.json text → [`CachedToken`] — schema 파싱 + JWT exp claim 디코드 합성.
pub(crate) fn build_cached_token_from_text(text: &str) -> Result<CachedToken, AuthError> {
    let parsed = parse_auth_json(text)?;
    let expires_at = decode_jwt_exp(&parsed.tokens.access_token)?;
    Ok(CachedToken {
        access_token: parsed.tokens.access_token,
        refresh_token: parsed.tokens.refresh_token,
        account_id: parsed.tokens.account_id,
        expires_at,
    })
}

/// JWT 의 `exp` claim 추출 → `SystemTime`.
///
/// JWT shape = `header.payload.signature` (각 base64url-encoded, padding 부재).
/// 본 함수는 payload 만 디코드 — *서명 검증 미수행*. ChatGPT subscription 의
/// access_token 은 OpenAI 자기 서명 + fug 가 자기 호출에 그대로 부착 — 서명
/// 검증 책임은 OpenAI 서버 (Codex backend). 본 함수의 책임은 *expiry 시점
/// 추출* 한정.
///
/// # Errors
///
/// - JWT shape 불일치 (점 2개 부재) → [`AuthError::Schema`].
/// - payload base64url 디코드 실패 → [`AuthError::Schema`].
/// - payload JSON 디코드 실패 또는 `exp` 필드 부재 / 비-u64 → [`AuthError::Schema`].
pub(crate) fn decode_jwt_exp(token: &str) -> Result<SystemTime, AuthError> {
    let mut parts = token.splitn(3, '.');
    let _header = parts
        .next()
        .ok_or_else(|| AuthError::Schema("JWT shape 불일치: header 부재".into()))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| AuthError::Schema("JWT shape 불일치: payload 부재".into()))?;
    if parts.next().is_none() {
        return Err(AuthError::Schema(
            "JWT shape 불일치: signature segment 부재".into(),
        ));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|e| AuthError::Schema(format!("JWT payload base64 디코드 실패: {e}")))?;
    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes)
        .map_err(|e| AuthError::Schema(format!("JWT payload JSON 디코드 실패: {e}")))?;
    let exp = payload
        .get("exp")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| AuthError::Schema("JWT payload exp claim 부재 또는 비-u64".into()))?;
    Ok(UNIX_EPOCH + Duration::from_secs(exp))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use crate::openai::auth::test_helpers::dummy_jwt_with_exp;

    use super::*;

    #[test]
    fn parses_well_formed_auth_json() {
        // arrange — codex CLI 가 작성한 일반 schema (D8 정합).
        let text = r#"
            {
              "tokens": {
                "access_token": "eyJ.AAA.bbb",
                "refresh_token": "rt-xyz",
                "id_token": "eyJ.IDT.ccc",
                "account_id": "acc-123"
              },
              "last_refresh": "2026-06-08T00:00:00Z"
            }
        "#;

        // act
        let parsed = parse_auth_json(text).expect("정상 schema 통과");

        // assert
        assert_eq!("eyJ.AAA.bbb", parsed.tokens.access_token);
        assert_eq!("rt-xyz", parsed.tokens.refresh_token);
        assert_eq!(Some("eyJ.IDT.ccc".to_string()), parsed.tokens.id_token);
        assert_eq!("acc-123", parsed.tokens.account_id);
        assert_eq!(
            Some("2026-06-08T00:00:00Z".to_string()),
            parsed.last_refresh,
        );
    }

    #[test]
    fn build_cached_token_from_text_parses_full_flow() {
        // arrange — auth.json + access_token = exp 가 박힌 dummy JWT.
        let exp_seconds = 1_767_225_600;
        let access_jwt = dummy_jwt_with_exp(exp_seconds);
        let text = format!(
            r#"{{
              "tokens": {{
                "access_token": "{access_jwt}",
                "refresh_token": "rt-abc",
                "account_id": "acc-7"
              }},
              "last_refresh": "2026-06-08T00:00:00Z"
            }}"#
        );

        // act
        let cached = build_cached_token_from_text(&text).expect("full flow");

        // assert
        assert_eq!(access_jwt, cached.access_token);
        assert_eq!("rt-abc", cached.refresh_token);
        assert_eq!("acc-7", cached.account_id);
        assert_eq!(
            UNIX_EPOCH + Duration::from_secs(exp_seconds),
            cached.expires_at,
        );
    }

    #[test]
    fn decode_jwt_exp_extracts_unix_seconds() {
        // arrange — exp = 2026-01-01T00:00:00Z 의 unix 초.
        let exp_seconds = 1_767_225_600;
        let token = dummy_jwt_with_exp(exp_seconds);

        // act
        let decoded = decode_jwt_exp(&token).expect("정상 JWT 디코드");

        // assert
        assert_eq!(UNIX_EPOCH + Duration::from_secs(exp_seconds), decoded);
    }

    #[test]
    fn decode_jwt_exp_rejects_shape_without_three_segments() {
        // arrange — 점 1개 (signature 부재).
        let token = "abc.def";

        // act
        let err = decode_jwt_exp(token).expect_err("3-segment 강제");

        // assert
        assert!(matches!(err, AuthError::Schema(ref msg) if msg.contains("signature")));
    }

    #[test]
    fn decode_jwt_exp_rejects_payload_missing_exp_claim() {
        // arrange — payload 안 exp 부재.
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(br#"{"sub":"acc-1"}"#);
        let signature = URL_SAFE_NO_PAD.encode(b"sig-dummy");
        let token = format!("{header}.{payload}.{signature}");

        // act
        let err = decode_jwt_exp(&token).expect_err("exp claim 강제");

        // assert
        assert!(matches!(err, AuthError::Schema(ref msg) if msg.contains("exp")));
    }
}
