//! `SessionId` — chat 대화의 영속화 단위 식별자.
//!
//! η-2c 진입 — Persistence backend (`fug-jsonl-persister` 등) 가 `<dir>/<id>.jsonl`
//! 파일 경로 자리에 사용. multi-session 관리 (list / delete / rename) 는
//! *Application layer* 책임 (`docs/concept/00-glossary.md § application §
//! persistence orchestration`).
//!
//! path traversal 방지는 *persister 측 sanitize* 책임 — 본 newtype 은 *형태만*
//! 표현. `SessionId("../etc/passwd".into())` 같은 입력은 jsonl persister 의
//! `session_path` 안 거부.

use core::fmt;

/// 한 chat 대화의 영속화 단위 식별자 — `String` newtype.
///
/// `JsonlPersister::session_path(&id)` 가 `<dir>/<id.0>.jsonl` 형태로 사용.
/// path traversal 입력 (`..`, `/` 포함) 은 persister 가 거부 — 본 newtype 자체는
/// 검증 0.
///
/// # 예시
///
/// ```
/// use fug_types::SessionId;
///
/// let id = SessionId("chat_2026_05_21".to_string());
/// assert_eq!("chat_2026_05_21", id.to_string());
/// assert_eq!("chat_2026_05_21", id.as_ref());
/// ```
///
/// # serde (feature `serde`)
///
/// transparent — JSON 표현은 *inner string* 그대로:
///
/// ```
/// # #[cfg(feature = "serde")]
/// # {
/// use fug_types::SessionId;
///
/// let id = SessionId("abc".into());
/// let json = serde_json::to_string(&id).unwrap();
/// assert_eq!(r#""abc""#, json);
///
/// let back: SessionId = serde_json::from_str(&json).unwrap();
/// assert_eq!(id, back);
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct SessionId(pub String);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

// `MessageId`/`ToolCallId` 와 일관 — `From` 변환 미제공 (사용자가 `SessionId(s)`
// 명시). 인자 순서 혼동 차단 정신 정합.

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::short("s_1")]
    #[case::longer("session_2026_05_21_a3b9c1")]
    fn session_id_display_and_as_ref_render_inner(#[case] inner: &str) {
        // arrange
        let id = SessionId(inner.to_string());

        // act + assert
        assert_eq!(inner, id.to_string());
        assert_eq!(inner, id.as_ref());
    }

    #[cfg(feature = "serde")]
    #[rstest]
    fn session_id_serde_round_trip_transparent_inner_string() {
        // arrange
        let id = SessionId("s_1".into());

        // act
        let json = serde_json::to_string(&id).expect("serialize");
        let back: SessionId = serde_json::from_str(&json).expect("deserialize");

        // assert — transparent: JSON 은 inner string 그대로.
        assert_eq!(r#""s_1""#, json);
        assert_eq!(id, back);
    }
}
