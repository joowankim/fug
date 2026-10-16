//! OAuth token → `~/.codex/auth.json` (또는 override path) 호환 작성 — FUG-130 D10.
//!
//! codex CLI 의 schema 그대로 작성 — `fug_llm::openai::auth::OpenAiAuthMode::
//! oauth_from_codex_auth` 가 *재해석 가능* (D2 정합). atomic write (tempfile +
//! rename) + 권한 0600 (Unix) — partial write / 누출 차단.

use std::fs;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;

use crate::error::{AppError, Result};

/// OAuth login flow 산출 — token exchange 응답 (browser callback / device code
/// 둘 다 동일 schema). [`write_auth_json`] 의 입력.
#[derive(Debug, Clone)]
pub struct LoginTokens {
    /// Bearer 부착에 사용 — JWT, `exp` claim 포함.
    pub access_token: String,
    /// `refresh_token` grant 용 — opaque.
    pub refresh_token: String,
    /// account_id 추출 source — JWT, `https://api.openai.com/auth.chatgpt_account_id`
    /// 또는 `sub` claim 보유.
    pub id_token: String,
}

/// codex CLI 의 `~/.codex/auth.json` schema 그대로 작성. parent dir 자동 생성
/// + atomic write (tempfile + rename) + Unix 권한 0600.
///
/// # Errors
///
/// - `id_token` 안 account_id claim 추출 실패 → [`AppError::OpenAiLogin`] (D10).
/// - parent dir 생성 실패 / tempfile write 실패 / rename 실패 → 동일.
pub fn write_auth_json(path: &Path, tokens: &LoginTokens) -> Result<()> {
    let account_id = extract_account_id(&tokens.id_token)?;
    let body = serialize_auth_json(tokens, &account_id, &Utc::now().to_rfc3339())?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| AppError::OpenAiLogin {
            cause: format!("parent dir 생성 실패: {}: {e}", parent.display()),
        })?;
    }

    let tmp_path = tmp_path_for(path);
    write_secure_file(&tmp_path, body.as_bytes())?;
    fs::rename(&tmp_path, path).map_err(|e| AppError::OpenAiLogin {
        cause: format!("rename {} → {}: {e}", tmp_path.display(), path.display()),
    })?;
    Ok(())
}

/// JSON 본문 — codex CLI 의 schema 그대로. pretty 출력으로 사용자 진입 자리
/// (`cat ~/.codex/auth.json` 디버그) 가독성.
fn serialize_auth_json(
    tokens: &LoginTokens,
    account_id: &str,
    last_refresh_rfc3339: &str,
) -> Result<String> {
    let json = serde_json::json!({
        "tokens": {
            "access_token": tokens.access_token,
            "refresh_token": tokens.refresh_token,
            "id_token": tokens.id_token,
            "account_id": account_id,
        },
        "last_refresh": last_refresh_rfc3339,
    });
    serde_json::to_string_pretty(&json).map_err(|e| AppError::OpenAiLogin {
        cause: format!("auth.json serialize: {e}"),
    })
}

/// `<path>.tmp` — atomic rename source. `path` 가 확장자 부재여도 `.tmp` 부착.
fn tmp_path_for(path: &Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".tmp");
    s.into()
}

/// Unix 권한 0600 으로 file 작성. Windows 는 default 권한 (`PermissionsExt`
/// 부재 — cfg 분기). content 는 fsync 후 반환 — rename 가 보장하는 atomic 안
/// data durability 보강.
#[cfg(unix)]
fn write_secure_file(path: &Path, content: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("open {} (0600): {e}", path.display()),
        })?;
    file.write_all(content).map_err(|e| AppError::OpenAiLogin {
        cause: format!("write {}: {e}", path.display()),
    })?;
    file.sync_all().map_err(|e| AppError::OpenAiLogin {
        cause: format!("sync {}: {e}", path.display()),
    })?;
    Ok(())
}

/// Windows fallback — 권한 자리 OS default.
#[cfg(not(unix))]
fn write_secure_file(path: &Path, content: &[u8]) -> Result<()> {
    fs::write(path, content).map_err(|e| AppError::OpenAiLogin {
        cause: format!("write {}: {e}", path.display()),
    })
}

/// id_token JWT 의 payload claim 안 ChatGPT account_id 추출. 시도 자리 순서:
///
/// 1. `https://api.openai.com/auth.chatgpt_account_id` — codex CLI 의 정식
///    claim 위치 (namespaced claim, OIDC 일반).
/// 2. top-level `chatgpt_account_id` — 미래 schema 변경 forward-compat.
/// 3. `sub` claim — 최후 fallback. OIDC 표준 claim 으로 부재 가능성 ≈ 0.
///
/// 모두 부재 시 [`AppError::OpenAiLogin`] — D10 의 fail-fast.
fn extract_account_id(id_token: &str) -> Result<String> {
    let payload = decode_jwt_payload(id_token)?;
    let auth_claim = payload
        .get("https://api.openai.com/auth")
        .and_then(|v| v.get("chatgpt_account_id"))
        .and_then(|v| v.as_str());
    if let Some(s) = auth_claim {
        return Ok(s.to_string());
    }
    if let Some(s) = payload
        .get("chatgpt_account_id")
        .and_then(|v| v.as_str())
    {
        return Ok(s.to_string());
    }
    if let Some(s) = payload.get("sub").and_then(|v| v.as_str()) {
        return Ok(s.to_string());
    }
    Err(AppError::OpenAiLogin {
        cause: "id_token claim 부재 — 시도 자리: \
                'https://api.openai.com/auth.chatgpt_account_id', \
                'chatgpt_account_id', 'sub' 셋 다 부재"
            .into(),
    })
}

/// JWT 의 payload (두 번째 segment) 를 base64url → JSON `Value` 디코드.
/// 서명 미검증 — 서명 검증 책임은 OpenAI 서버 (id_token 소비자).
fn decode_jwt_payload(token: &str) -> Result<serde_json::Value> {
    let mut parts = token.splitn(3, '.');
    let _header = parts.next().ok_or_else(|| AppError::OpenAiLogin {
        cause: "id_token JWT shape 불일치: header 부재".into(),
    })?;
    let payload_b64 = parts.next().ok_or_else(|| AppError::OpenAiLogin {
        cause: "id_token JWT shape 불일치: payload 부재".into(),
    })?;
    parts.next().ok_or_else(|| AppError::OpenAiLogin {
        cause: "id_token JWT shape 불일치: signature segment 부재".into(),
    })?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!("id_token payload base64 디코드 실패: {e}"),
        })?;
    serde_json::from_slice(&bytes).map_err(|e| AppError::OpenAiLogin {
        cause: format!("id_token payload JSON 디코드 실패: {e}"),
    })
}

/// `dead_code` 가리기용 — 외부 사용자가 본 entry 의 *test fixture* 진입
/// 자리 (FUG-127 의 `test_helpers::dummy_jwt_with_exp` 와 같은 자리). exp
/// claim + 임의 추가 claim 합성.
#[cfg(test)]
fn dummy_jwt_with_claims(payload: &serde_json::Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload_b = URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload).expect("serialize"));
    let signature = URL_SAFE_NO_PAD.encode(b"sig-dummy");
    format!("{header}.{payload_b}.{signature}")
}

/// codex CLI 호환 확인용 — 작성한 auth.json 의 schema 가 [`AuthJsonShape`]
/// 으로 재해석 가능. fug-llm 의 [`fug_llm::openai::auth::OpenAiAuthMode::
/// oauth_from_codex_auth`] 도 *동일 schema 가정* — 본 shape 가 그것의 회귀
/// 자리.
#[cfg(test)]
#[derive(Debug, serde::Deserialize)]
struct AuthJsonShape {
    tokens: TokensShape,
    last_refresh: String,
}

#[cfg(test)]
#[derive(Debug, serde::Deserialize)]
struct TokensShape {
    access_token: String,
    refresh_token: String,
    id_token: String,
    account_id: String,
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// id_token 합성 — codex CLI 의 정식 nested claim.
    fn id_token_with_nested_account_id(account_id: &str, exp: u64) -> String {
        dummy_jwt_with_claims(&serde_json::json!({
            "exp": exp,
            "sub": "user-sub",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": account_id,
            },
        }))
    }

    /// access_token 합성 — exp 박힘 (fug-llm 의 decode_jwt_exp 가 검증).
    fn access_token_with_exp(exp: u64) -> String {
        dummy_jwt_with_claims(&serde_json::json!({ "exp": exp }))
    }

    #[test]
    fn extract_account_id_reads_nested_claim_first() {
        // arrange — D10 (1) 자리. namespaced claim.
        let token = id_token_with_nested_account_id("acc-nested-1", 1_999_999_999);

        // act
        let id = extract_account_id(&token).expect("nested claim 추출");

        // assert
        assert_eq!("acc-nested-1", id);
    }

    #[test]
    fn extract_account_id_falls_back_to_top_level_claim_when_nested_absent() {
        // arrange — D10 (2) 자리. namespaced claim 부재, top-level 진입.
        let token = dummy_jwt_with_claims(&serde_json::json!({
            "exp": 1_999_999_999_u64,
            "sub": "user-sub",
            "chatgpt_account_id": "acc-top-2",
        }));

        // act
        let id = extract_account_id(&token).expect("top-level claim 추출");

        // assert
        assert_eq!("acc-top-2", id);
    }

    #[test]
    fn extract_account_id_falls_back_to_sub_claim_when_chatgpt_account_id_absent() {
        // arrange — D10 (3) 자리. 최후 fallback `sub`.
        let token = dummy_jwt_with_claims(&serde_json::json!({
            "exp": 1_999_999_999_u64,
            "sub": "user-sub-fallback",
        }));

        // act
        let id = extract_account_id(&token).expect("sub fallback");

        // assert
        assert_eq!("user-sub-fallback", id);
    }

    #[test]
    fn extract_account_id_returns_login_error_when_all_candidates_absent() {
        // arrange — exp 만 박힘, 모든 account_id 후보 부재.
        let token = dummy_jwt_with_claims(&serde_json::json!({ "exp": 1_999_999_999_u64 }));

        // act
        let err = extract_account_id(&token).expect_err("모든 claim 부재 → Err");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("claim 부재"));
                assert!(cause.contains("chatgpt_account_id"));
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[test]
    fn extract_account_id_returns_login_error_for_malformed_jwt() {
        // arrange — segment 2개 (signature 부재) — JWT shape 불일치.
        let token = "abc.def";

        // act
        let err = extract_account_id(token).expect_err("malformed JWT");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("JWT shape") || cause.contains("signature"));
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[test]
    fn write_auth_json_produces_file_parseable_as_codex_schema() {
        // arrange — 작성 후 schema 재해석 (codex CLI 호환 회귀, D2 정합).
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("auth.json");
        let tokens = LoginTokens {
            access_token: access_token_with_exp(1_999_999_999),
            refresh_token: "rt-fresh".into(),
            id_token: id_token_with_nested_account_id("acc-write-1", 1_999_999_999),
        };

        // act
        write_auth_json(&path, &tokens).expect("정상 작성");

        // assert — schema 그대로 재해석 + 값 보존.
        let text = std::fs::read_to_string(&path).expect("read back");
        let parsed: AuthJsonShape = serde_json::from_str(&text).expect("codex schema 정합");
        assert_eq!(tokens.access_token, parsed.tokens.access_token);
        assert_eq!(tokens.refresh_token, parsed.tokens.refresh_token);
        assert_eq!(tokens.id_token, parsed.tokens.id_token);
        assert_eq!("acc-write-1", parsed.tokens.account_id);
        // RFC3339 timestamp — non-empty + `T` 포함 (UTC 형식 강제).
        assert!(parsed.last_refresh.contains('T'));
    }

    #[test]
    fn write_auth_json_is_readable_by_fug_llm_oauth_from_codex_auth() {
        // arrange — D12 의 *zero adapter 변경* 회귀. fug 가 작성한
        // file 을 fug-llm 의 production 진입점 (oauth_from_codex_auth) 으로
        // *읽기 가능* 한지 — codex CLI 호환의 가장 강한 정합 회귀.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("auth.json");
        let tokens = LoginTokens {
            access_token: access_token_with_exp(1_999_999_999),
            refresh_token: "rt-x".into(),
            id_token: id_token_with_nested_account_id("acc-llm-2", 1_999_999_999),
        };
        write_auth_json(&path, &tokens).expect("작성");

        // act — fug-llm 의 production 진입점 호출.
        let mode = fug_llm::openai::OpenAiAuthMode::oauth_from_codex_auth(path.clone())
            .expect("fug-llm reads codex-shaped auth.json");

        // assert — 추출된 account_id 가 본 crate 가 작성한 값과 일치.
        let account_id = futures::executor::block_on(mode.oauth_account_id());
        assert_eq!(Some("acc-llm-2".to_string()), account_id);
    }

    #[cfg(unix)]
    #[test]
    fn write_auth_json_sets_unix_permission_0600() {
        // arrange + act — Unix 권한 0600 회귀 (수동 검증 (a) 의 자동 회귀).
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("auth.json");
        let tokens = LoginTokens {
            access_token: access_token_with_exp(1_999_999_999),
            refresh_token: "rt".into(),
            id_token: id_token_with_nested_account_id("acc-perm", 1_999_999_999),
        };
        write_auth_json(&path, &tokens).expect("write");

        // assert
        let mode = std::fs::metadata(&path).expect("stat").permissions().mode();
        assert_eq!(0o600, mode & 0o777, "권한 = 0600 (umask 영향 부재)");
    }

    #[test]
    fn write_auth_json_creates_parent_directory_when_missing() {
        // arrange — `~/.codex/` 자체가 부재 자리 (첫 login 진입 자리).
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("does-not-exist").join("yet").join("auth.json");
        let tokens = LoginTokens {
            access_token: access_token_with_exp(1_999_999_999),
            refresh_token: "rt".into(),
            id_token: id_token_with_nested_account_id("acc-mkdir", 1_999_999_999),
        };

        // act + assert
        write_auth_json(&nested, &tokens).expect("auto mkdir");
        assert!(nested.exists());
    }

    #[test]
    fn write_auth_json_overwrites_existing_file_with_new_tokens() {
        // arrange — 산출 #15 (f) 의 회귀. 이전 token 부재 + 새 token 진입.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("auth.json");
        std::fs::write(&path, r#"{"tokens":{"access_token":"OLD","refresh_token":"OLD","id_token":"OLD","account_id":"OLD"},"last_refresh":"old"}"#)
            .expect("seed pre-existing");

        let tokens = LoginTokens {
            access_token: access_token_with_exp(1_999_999_999),
            refresh_token: "rt-new".into(),
            id_token: id_token_with_nested_account_id("acc-overwrite", 1_999_999_999),
        };

        // act
        write_auth_json(&path, &tokens).expect("overwrite");

        // assert — 이전 OLD 값 부재 + 새 token 만 잔존.
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains(r#""OLD""#));
        assert!(text.contains(&tokens.refresh_token));
    }
}
