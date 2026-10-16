//! PKCE (RFC 7636) verifier + S256 challenge — FUG-130 D5.
//!
//! `PkceVerifier` 와 `PkceChallenge` 둘 다 newtype — 두 값이 서로 *섞이지
//! 않도록* 타입으로 강제 (§ 2 정합). verifier 는 *생성 시점* 에 길이 / 알파벳
//! 검증 (43 char, RFC 7636 § 4.1 의 unreserved 부분 한정).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use sha2::{Digest, Sha256};

/// PKCE verifier 길이 — RFC 7636 § 4.1 의 허용 범위 (43..=128) 의 *최소값*
/// 고정. base64url 의 32 byte (43 char) 가 진입 가능 최소 길이 + entropy 256
/// bit — Authorization Code interception 차단에 충분.
const VERIFIER_LEN: usize = 43;

/// RFC 7636 § 4.1 unreserved 문자 셋 — `[A-Za-z0-9-._~]`. 본 구현은 `[A-Za-z0-9]`
/// 한정 (`-._~` 제외) — 알파벳 64 → 62 로 줄이되, 길이 43 char 시 entropy
/// 256 bit 이상 보존 (`log2(62^43) ≈ 256.1 bit`).
const VERIFIER_ALPHABET: &[u8; 62] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// PKCE Code Verifier — Authorization Code 발급 후 Token Exchange 시점에
/// 그대로 송신. *brower flow 의 listener task 와 token POST 호출자 사이의
/// 비밀* — 외부 노출 부재 (`Debug` 마스킹).
///
/// `Debug` 는 raw 노출 차단 위해 custom impl — `derive(Debug)` 진입 0.
/// `Display` 도 동일 이유로 *부재* — 비밀값 자리 print / log 진입 시
/// Authorization Code interception 위험. 외부 진입은 [`Self::as_str`] 한
/// 자리. `PartialEq, Eq, Hash` 는 Newtype 표준 derive 정합 — 외부에서
/// forged 값 시도 위협 모델 0 (listener = loopback ephemeral port + 1회 +
/// 5분 timeout) 이라 timing attack 무관.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PkceVerifier(String);

impl PkceVerifier {
    /// `OsRng` 으로 [`VERIFIER_LEN`] char [`VERIFIER_ALPHABET`] verifier 생성.
    pub fn generate() -> Self {
        let mut rng = rand::thread_rng();
        let s: String = (0..VERIFIER_LEN)
            .map(|_| {
                let idx = rng.gen_range(0..VERIFIER_ALPHABET.len());
                VERIFIER_ALPHABET[idx] as char
            })
            .collect();
        Self(s)
    }

    /// 외부 테스트 자리 — 알려진 verifier 의 challenge 회귀에 사용.
    /// production 코드 진입 부재 (`PkceVerifier::generate` 만 사용).
    #[cfg(test)]
    fn from_known(s: &str) -> Self {
        Self(s.to_string())
    }

    /// raw verifier 문자열 — Token Exchange POST body 의 `code_verifier`
    /// field 에 그대로 송신. 외부 노출 자리 한 자리 한정.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PkceVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PkceVerifier").field(&"***").finish()
    }
}

/// PKCE Code Challenge — Authorization 진입 URL 의 `code_challenge` query
/// 자리. SHA-256(verifier) 의 base64url-no-pad 인코드 — RFC 7636 § 4.2 정합.
///
/// challenge 는 *비밀 부재* (verifier 의 SHA-256 해시) 라 노출 무해. 다만
/// 외부 사용 자리 = `authorize_url` 의 query 한 자리 — `Display` 진입 자리
/// 0 이라 *yagni* 정합으로 부재 (`as_str` 한 자리). `PartialEq, Eq, Hash`
/// 는 Newtype 표준 derive 정합.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PkceChallenge(String);

impl PkceChallenge {
    /// `BASE64URL_NO_PAD(SHA256(verifier))` 합성 — RFC 7636 S256 method.
    pub fn from_verifier(verifier: &PkceVerifier) -> Self {
        let digest = Sha256::digest(verifier.0.as_bytes());
        let encoded = URL_SAFE_NO_PAD.encode(digest);
        Self(encoded)
    }

    /// raw challenge 문자열 — Authorization URL 의 `code_challenge` query 값
    /// 한 자리 한정. challenge 자체는 *비밀 부재* (verifier 의 해시) — 표면
    /// 노출 무해.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PkceChallenge").field(&self.0).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_generate_returns_43_char_string_with_unreserved_alphabet() {
        // arrange + act
        let v = PkceVerifier::generate();

        // assert — 길이 43 + 알파벳 [A-Za-z0-9] 한정.
        assert_eq!(VERIFIER_LEN, v.as_str().len(), "verifier 길이 = 43");
        for c in v.as_str().chars() {
            assert!(
                c.is_ascii_alphanumeric(),
                "alphanumeric 외 문자 출현: {c:?}",
            );
        }
    }

    #[test]
    fn two_generated_verifiers_differ() {
        // arrange + act — csprng 자리 — 동일 verifier 출현 확률 ≈ 1/(62^43).
        let a = PkceVerifier::generate();
        let b = PkceVerifier::generate();

        // assert
        assert_ne!(a.as_str(), b.as_str());
    }

    #[test]
    fn challenge_matches_rfc7636_known_vector() {
        // RFC 7636 § 4.2 Appendix B — verifier =
        // "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk" 의 S256 challenge =
        // "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM". 본 verifier 는
        // 43 char 정합 (분기 통과 — 본 codebase 의 알파벳 제약은 *생성* 시점
        // 한정, *from_known* 진입 자리는 verifier 의 외부 출처 허용).

        // arrange
        let verifier = PkceVerifier::from_known("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");

        // act
        let challenge = PkceChallenge::from_verifier(&verifier);

        // assert — RFC 7636 Appendix B 의 known vector.
        assert_eq!(
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            challenge.as_str(),
        );
    }

    #[test]
    fn verifier_debug_masks_raw_secret() {
        // arrange — challenge 는 hash 결과 → 노출 무해, verifier 는 비밀 → 마스킹.
        let verifier = PkceVerifier::from_known("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");

        // act
        let dbg = format!("{verifier:?}");

        // assert
        assert!(!dbg.contains("dBjftJeZ"));
        assert!(dbg.contains("***"));
    }
}
