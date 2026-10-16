//! 3 sub-module 의 unit test 가 공유하는 fixture helper.
//!
//! `dummy_jwt_with_exp` — given `exp` 의 dummy JWT 합성 (header / signature 는
//! 임의 base64url). schema (decode_jwt_exp / build_cached_token_from_text) +
//! refresh (resolve_oauth_token / refresh_oauth_token) + mode
//! (oauth_from_codex_auth) 3 bucket 전부 호출.

#![cfg(test)]

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(super) fn dummy_jwt_with_exp(exp: u64) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let payload_json = format!(r#"{{"exp":{exp}}}"#);
    let payload = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(b"sig-dummy");
    format!("{header}.{payload}.{signature}")
}
