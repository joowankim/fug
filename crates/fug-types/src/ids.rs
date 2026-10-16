//! Newtype wrapper — `MessageId`, `ToolCallId`.

use core::fmt;

/// 메시지 식별자 — `String` 직접 사용 대신 newtype 으로 *인자 순서 혼동 차단*.
///
/// 표준 trait: `Clone`/`Debug`/`PartialEq`/`Eq`/`Hash`/`Display`/`AsRef<str>`.
/// 검증 로직은 현재 없음 — 필요해지면 private constructor 로 진화.
///
/// # 예시
///
/// ```
/// use fug_types::MessageId;
///
/// let id = MessageId("m_01".to_string());
/// assert_eq!("m_01", id.to_string());
/// assert_eq!("m_01", id.as_ref());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct MessageId(pub String);

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for MessageId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Tool call 식별자 — `MessageId` 와 동일한 패턴.
///
/// # 예시
///
/// ```
/// use fug_types::ToolCallId;
///
/// let id = ToolCallId("call_42".to_string());
/// assert_eq!("call_42", format!("{}", id));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ToolCallId(pub String);

impl fmt::Display for ToolCallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ToolCallId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::short("m_1")]
    #[case::with_underscores("msg_with_long_identifier_42")]
    fn message_id_display_and_as_ref_render_inner(#[case] inner: &str) {
        // arrange
        let id = MessageId(inner.to_string());

        // act + assert
        assert_eq!(inner, id.to_string());
        assert_eq!(inner, id.as_ref());
    }

    #[rstest]
    #[case::short("c_1")]
    #[case::with_underscores("call_with_long_identifier_99")]
    fn tool_call_id_display_and_as_ref_render_inner(#[case] inner: &str) {
        // arrange
        let id = ToolCallId(inner.to_string());

        // act + assert
        assert_eq!(inner, id.to_string());
        assert_eq!(inner, id.as_ref());
    }
}
