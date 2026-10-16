//! Callback URL query 의 의미 매개 추출 — `code` / `state` / `error`.
//!
//! pure helper — TCP stream / HTTP response 책임 부재. `extract_callback_params`
//! 가 raw query string 을 받아 [`CallbackParams`] 합성, 호출자
//! ([`super::listener::handle_one_callback`]) 가 그 결과를 *3 가드 순서*
//! (oauth_error → state → code) 로 분기.

use super::oauth::parse_query_pairs;

/// callback URL query 에서 추출한 세 매개. 일반 OAuth flow 의 `code` 또는
/// 사용자 거부 시 `error` 둘 중 하나 + `state` (CSRF 차단).
#[derive(Debug, Default)]
pub(super) struct CallbackParams {
    pub(super) code: Option<String>,
    pub(super) state: Option<String>,
    pub(super) oauth_error: Option<String>,
}

/// callback query string → 세 의미 매개 (`code` / `state` / `error`) 추출.
pub(super) fn extract_callback_params(query: &str) -> CallbackParams {
    let mut params = CallbackParams::default();
    for (k, v) in parse_query_pairs(query) {
        match k.as_str() {
            "code" => params.code = Some(v),
            "state" => params.state = Some(v),
            "error" => params.oauth_error = Some(v),
            _ => {}
        }
    }
    params
}
