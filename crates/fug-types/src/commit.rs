//! Typestate pair (I2) — `Partial<M>` 는 자유 생성, `Committed<M>` 는
//! `Partial::commit()` 을 거쳐야만 만들어진다.
//!
//! # serde (feature `serde`, η-2c)
//!
//! - `Partial<M>` — `Serialize + Deserialize` 둘 다 (`#[serde(transparent)]`).
//!   *load 경로* (`fug-jsonl-persister`) 에서 jsonl 한 줄을 `Partial<AgentMessage<C>>`
//!   로 deserialize 후 `.commit()` → `Committed`.
//! - `Committed<M>` — `Serialize` *만*. `Deserialize` 의도적 부재 — *외부에서
//!   직접 deserialize 로 commit() 우회 차단*. typestate I2 invariant 보존.

/// 아직 commit 되지 않은 메시지 (streaming partial 포함).
///
/// 외부에서 자유 생성 가능 — Turn-Stage 가 stream 진행 중 yield 하는 in-flight
/// 상태. transcript 진입 *불가*.
///
/// # 예시
///
/// ```
/// use fug_types::Partial;
///
/// let partial = Partial("hello".to_string());
/// assert_eq!("hello", partial.0);
/// ```
///
/// # serde (feature `serde`)
///
/// `#[serde(transparent)]` — JSON 표현은 inner `M` 그대로 (`Partial("a")`
/// → `"a"`):
///
/// ```
/// # #[cfg(feature = "serde")]
/// # {
/// use fug_types::Partial;
///
/// let p = Partial("hello".to_string());
/// let json = serde_json::to_string(&p).unwrap();
/// assert_eq!(r#""hello""#, json);
///
/// let back: Partial<String> = serde_json::from_str(&json).unwrap();
/// assert_eq!(p, back);
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Partial<M>(pub M);

impl<M> Partial<M> {
    /// `Partial<M>` → `Committed<M>` 의 *유일한* 진입점.
    ///
    /// `self` 소비 — 같은 메시지를 다시 `Partial` 로 다룰 수 없다.
    ///
    /// # 예시
    ///
    /// ```
    /// use fug_types::Partial;
    ///
    /// let committed = Partial(42u32).commit();
    /// assert_eq!(42, committed.into_inner());
    /// ```
    pub fn commit(self) -> Committed<M> {
        Committed(self.0)
    }
}

/// Commit 된 메시지 — transcript 진입 허용 (I2).
///
/// **Private constructor**: 외부 crate 는 `Committed(x)` 로 생성 불가.
/// `Partial::commit()` 이 유일한 생성 경로.
///
/// # serde (feature `serde`)
///
/// `Serialize` *만* — *외부 deserialize 진입 자체 차단*. load 경로는 *반드시*
/// `Partial<M>` 로 deserialize 후 `.commit()` 통과 (typestate I2 invariant
/// 보존). `#[serde(transparent)]` 라 JSON 표현은 inner `M` 그대로.
///
/// # 외부 생성 차단 (compile_fail)
///
/// ```compile_fail
/// use fug_types::Committed;
/// let _ = Committed(42u32);  // ERROR: tuple struct constructor `Committed` is private
/// ```
///
/// # 예시 (정상 경로)
///
/// ```
/// use fug_types::Partial;
///
/// let committed = Partial("msg".to_string()).commit();
/// assert_eq!("msg", committed.get());
/// ```
///
/// # serde Serialize 예시
///
/// ```
/// # #[cfg(feature = "serde")]
/// # {
/// use fug_types::Partial;
///
/// let c = Partial("hello".to_string()).commit();
/// let json = serde_json::to_string(&c).unwrap();
/// assert_eq!(r#""hello""#, json);
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Committed<M>(M);

impl<M> Committed<M> {
    /// 내부 메시지에 immutable 접근.
    pub fn get(&self) -> &M {
        &self.0
    }

    /// 내부 메시지를 소비하며 추출.
    pub fn into_inner(self) -> M {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_consumes_partial_and_preserves_inner() {
        // arrange
        let partial = Partial(42u32);

        // act
        let committed = partial.commit();

        // assert
        assert_eq!(42, committed.into_inner());
    }

    #[test]
    fn partial_exposes_inner_via_pub_field() {
        // arrange + act
        let partial = Partial("abc".to_string());

        // assert
        assert_eq!("abc", partial.0);
    }

    #[cfg(feature = "serde")]
    mod serde_tests {
        use super::*;

        #[test]
        fn partial_serializes_transparently_as_inner() {
            // arrange
            let p = Partial(42u32);

            // act
            let json = serde_json::to_string(&p).expect("serialize");

            // assert — transparent: outer struct 의 wrapper layer 없음.
            assert_eq!("42", json);
        }

        #[test]
        fn partial_deserialize_transparent_round_trip() {
            // arrange
            let p = Partial("hello".to_string());
            let json = serde_json::to_string(&p).expect("serialize");

            // act
            let back: Partial<String> = serde_json::from_str(&json).expect("deserialize");

            // assert
            assert_eq!(p, back);
        }

        #[test]
        fn committed_serializes_transparently_as_inner() {
            // arrange — Committed 는 commit() 통과만 생성 가능.
            let c = Partial(42u32).commit();

            // act
            let json = serde_json::to_string(&c).expect("serialize");

            // assert — transparent: inner u32 그대로.
            assert_eq!("42", json);
        }

        #[test]
        fn load_path_pattern_partial_deserialize_then_commit() {
            // arrange — *실 load 경로 simulation*: serialized line → Partial deserialize → commit.
            let json = "42";

            // act
            let partial: Partial<u32> = serde_json::from_str(json).expect("deserialize");
            let committed = partial.commit();

            // assert — 정상 진입 경로로 Committed 생성 성공.
            assert_eq!(42, committed.into_inner());
        }
    }
}
