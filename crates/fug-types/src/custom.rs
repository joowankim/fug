//! Custom message marker — driver 별 메시지를 kernel 이 *opaque* 로 다룬다.

/// Driver-specific 메시지 marker.
///
/// kernel 은 `C` 를 *해석하지 않는다*. routing/의미 부여는 driver 의
/// `KernelHooks` 책임. `Serialize` 같은 추가 trait 는 driver bound 로 두고
/// kernel 에는 강요하지 않는다.
///
/// # 예시
///
/// ```
/// use fug_types::{CustomMsg, NoCustom};
///
/// fn assert_custom<C: CustomMsg>() {}
/// assert_custom::<NoCustom>();
/// ```
pub trait CustomMsg: Clone + Send + Sync + 'static {}

/// Custom 메시지 미사용 시의 디폴트 marker.
///
/// 단위 struct — 값 자체는 무의미. driver 가 custom 메시지를 도입하기 전까지
/// `AgentMessage<NoCustom>` / `AgentEvent<NoCustom>` 형태로 사용.
///
/// # 예시
///
/// ```
/// use fug_types::NoCustom;
///
/// let _: NoCustom = NoCustom;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NoCustom;

impl CustomMsg for NoCustom {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_custom_satisfies_custom_msg_bound() {
        // arrange
        fn assert_custom<C: CustomMsg>(_: C) {}

        // act + assert (compile-time bound + 런타임 호출)
        assert_custom(NoCustom);
    }

    #[test]
    fn no_custom_copy_yields_equal_value() {
        // arrange
        let original = NoCustom;

        // act
        let copy = original;
        let from_default: NoCustom = {
            fn make_default<T: Default>() -> T {
                T::default()
            }
            make_default()
        };

        // assert
        assert_eq!(original, copy);
        assert_eq!(original, from_default);
    }
}
