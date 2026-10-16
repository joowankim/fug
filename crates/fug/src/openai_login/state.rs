//! OAuth `state` 매개 — FUG-130 D8 의 CSRF 차단.
//!
//! Authorization 진입 URL 의 `state` query 자리 + browser callback 의 `state`
//! query 자리 둘 다 같은 값 — 다른 process / attacker 의 위변조 callback 을
//! 차단한다 (자기 발급 state 외 reject).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore as _;

/// state 의 raw entropy 크기 — 32 byte = 256 bit. base64url-no-pad 인코드 후
/// 43 char 문자열 (PKCE verifier 와 동등 길이).
const STATE_BYTES: usize = 32;

/// OAuth `state` newtype — 자기 발급 값 보관 + callback 값과의 *eq 검증* 한 자리.
/// `Debug` 마스킹 — `state` 가 callback 의 *비밀 매개* 자리 (attacker 가 모르면
/// 차단 불가) — log 노출 차단.
///
/// `Debug` 는 raw 노출 차단 위해 custom impl — `derive(Debug)` 진입 0.
/// `Display` 도 동일 이유로 *부재* — print / log 진입 시 attacker 의 forged
/// callback 가능. 외부 진입은 [`Self::as_str`] (authorize URL 자리) +
/// [`Self::matches`] (eq 검증 자리) 한정. `PartialEq, Eq, Hash` 는 Newtype
/// 표준 derive 정합 — *외부에서 forged 값 시도* 위협 모델 0 (listener =
/// loopback ephemeral port + 1회 + 5분 timeout) 이라 timing attack 무관.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct OauthState(String);

impl OauthState {
    /// `OsRng` 으로 [`STATE_BYTES`] byte 추출 → base64url 인코드.
    pub fn generate() -> Self {
        let mut bytes = [0u8; STATE_BYTES];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// 외부 callback 의 `state` query 값과 정확 일치 검증 — § 1 의 CSRF
    /// 차단. 불일치 시 caller (login flow) 가 `AppError::OpenAiLogin` 합성.
    pub fn matches(&self, callback_state: &str) -> bool {
        self.0 == callback_state
    }

    /// raw state — Authorization URL 의 `state` query 한 자리 한정.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for OauthState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("OauthState").field(&"***").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_returns_base64url_43_char_string() {
        // arrange + act — 32 byte → base64url-no-pad = 43 char (`⌈32 * 4 / 3⌉
        // = 43` after stripping `=`).
        let s = OauthState::generate();

        // assert
        assert_eq!(43, s.as_str().len());
        for c in s.as_str().chars() {
            assert!(
                c.is_ascii_alphanumeric() || c == '-' || c == '_',
                "base64url 외 문자: {c:?}",
            );
        }
    }

    #[test]
    fn two_generated_states_differ() {
        // arrange + act — csprng 자리.
        let a = OauthState::generate();
        let b = OauthState::generate();

        // assert
        assert_ne!(a.as_str(), b.as_str());
    }

    #[test]
    fn matches_returns_true_for_identical_value() {
        // arrange
        let s = OauthState::generate();
        let echo = s.as_str().to_string();

        // act + assert
        assert!(s.matches(&echo));
    }

    #[test]
    fn matches_returns_false_for_modified_value() {
        // arrange — attacker 가 callback URL 의 state 를 위변조.
        let s = OauthState::generate();
        let tampered = format!("{}X", s.as_str()); // 1 char 끝에 부착.

        // act + assert
        assert!(!s.matches(&tampered));
    }

    #[test]
    fn matches_returns_false_for_empty_callback() {
        // arrange — attacker 가 state 자체 부재 callback 진입.
        let s = OauthState::generate();

        // act + assert
        assert!(!s.matches(""));
    }

    #[test]
    fn debug_masks_raw_state_value() {
        // arrange
        let s = OauthState::generate();
        let raw = s.as_str().to_string();

        // act
        let dbg = format!("{s:?}");

        // assert — raw 값 노출 0 + 마스킹 표시.
        assert!(!dbg.contains(&raw));
        assert!(dbg.contains("***"));
    }
}
