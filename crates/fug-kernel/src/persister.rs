//! `Persister<C>` — chat/task mode 의 *세션 영속화* port trait.
//!
//! η-2c (FUG-31) 진입. `LlmClient` / `Clock` 과 동등 *Adapter layer port* 자리 —
//! kernel 안에 trait 만 두고 구체 구현 (`fug-jsonl-persister` 등) 은 별 crate.
//! ground-truth § 4 외부 의존 격리 정신 정합.
//!
//! 본 trait 는 *kernel 이 직접 호출하지 않는다*. 호출자는 *mode 의 routing task*
//! (η-2c: `fug-loop/src/chat/routing/mod.rs` 의 `kernel_commits` arm). kernel
//! 안 둔 이유: *adapter crate 가 mode 의존 없이 trait 만 import* — `fug-llm`
//! 이 fug-kernel 의 `LlmClient` 만 의존하는 패턴과 정확 정합.

use std::marker::PhantomData;

use async_trait::async_trait;
use fug_types::{AgentMessage, Committed, CustomMsg, SessionId};

/// 세션 영속화 backend port.
///
/// 2 method 만 — *minimal API*. 두 번째 호출자 (e.g., θ-2a task-loop persistence)
/// 발견 시 그 시점에 표면 진화 (`transaction` / `checkpoint` 등).
///
/// # 의미론
///
/// - `save` — *append-only*. 한 commit 메시지를 *세션의 끝* 에 추가. 호출 순서가
///   *그대로* load 순서. routing task 가 매 `kernel_commits.recv()` 마다 호출.
/// - `load_session` — 세션의 모든 commit 메시지를 *save 순서대로* 반환. session
///   부재 시 *empty `Vec`* 반환 권장 (또는 adapter 정의 에러). resume 흐름이
///   본 결과를 새 IdleChat 의 `start(prompts)` 에 전달.
///
/// # Required practices
///
/// - **single writer assumption** — 같은 `session_id` 에 *동시 writer 0*. 다중
///   writer 시 jsonl 손상 가능 (interleaved line). 본 trait 자체는 *방어 0* —
///   adapter (e.g., file lock) 또는 호출자 (e.g., Application layer 의 session
///   acquire) 책임.
/// - `save` 실패 시 chat-loop 의 `PersistErrorHandler` 가 호출됨 — 본 trait 의
///   에러는 *데이터* (ground-truth § 6) 로 다뤄지고 *루프 진행 차단 안 함*.
///
/// # 예시 (mock adapter — 컴파일 확인용)
///
/// ```rust,no_run
/// use async_trait::async_trait;
/// use fug_kernel::Persister;
/// use fug_types::{AgentMessage, Committed, CustomMsg, NoCustom, SessionId};
///
/// struct InMemoryPersister;
///
/// #[derive(Debug, thiserror::Error)]
/// #[error("in-memory persister never errors")]
/// struct Never;
///
/// #[async_trait]
/// impl Persister<NoCustom> for InMemoryPersister {
///     type Error = Never;
///
///     async fn save(
///         &self,
///         _session_id: &SessionId,
///         _commit: &Committed<AgentMessage<NoCustom>>,
///     ) -> Result<(), Self::Error> {
///         Ok(())
///     }
///
///     async fn load_session(
///         &self,
///         _session_id: &SessionId,
///     ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
///         Ok(Vec::new())
///     }
/// }
/// ```
#[async_trait]
pub trait Persister<C: CustomMsg>: Send + Sync {
    /// adapter 별 에러 타입 — `thiserror` 권장 (`Box<dyn Error>` 도 허용).
    type Error: std::error::Error + Send + Sync + 'static;

    /// 한 commit 메시지를 session 에 append.
    ///
    /// routing task 가 매 `kernel_commits.recv()` 마다 호출. 실패 시 chat-loop
    /// 의 `PersistErrorHandler` 가 호출됨 + routing 진행 계속.
    async fn save(
        &self,
        session_id: &SessionId,
        commit: &Committed<AgentMessage<C>>,
    ) -> Result<(), Self::Error>;

    /// session 의 모든 commit 메시지를 *append 순서대로* 로드 — resume 시 호출.
    ///
    /// session 부재 시 *empty `Vec`* 반환 권장 — fresh session 시작과 *동등
    /// 의미*. 다만 adapter 가 *부재를 에러* 로 다루는 정책 가능 (e.g., "session
    /// must exist").
    async fn load_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<C>>>, Self::Error>;
}

/// `LlmClient` 의 `NoLlm` 미러 — builder typestate 의 *persister 미설정* marker.
///
/// `Persister<C>` 안 impl → routing task 가 commits 를 *드레인만* (η-1 동작
/// 보존). builder 의 `P = NoPersister` default 자리.
///
/// # 예시
///
/// ```
/// use fug_kernel::NoPersister;
///
/// // marker 는 단위 struct — 값 자체는 무의미.
/// let _ = NoPersister;
/// ```
pub struct NoPersister;

/// type-erased `Persister<C>` 호출 자리 — *mode 의 routing task* 가
/// `Arc<dyn CommitSaver<C>>` 로 보유.
///
/// **외부 사용자 직접 구현/호출 의도 없음** — loop crate (chat-loop / task-loop 등)
/// 의 routing task internal 자리. 외부 사용자는 *`Persister<C>` adapter 작성* +
/// *`IdleChat`/`IdleTask` builder 의 `.persister(...)` 주입* 만 사용.
///
/// `pub` 이유: routing task 가 *fug-kernel 외부 crate* 라 trait 본체 import 필요.
/// dyn-compatibility + 단위 테스트 도달성 확보.
///
/// θ-2a (FUG-34) 추출. η-2c 시점에는 *chat-mode crate-private* 였으나, task-mode
/// 가 *두 번째 호출자* 등장하며 fug-kernel 으로 흡수. `Persister<C>` 의 *associated
/// `Error` 타입* 을 `Box<dyn Error + Send + Sync>` 로 erase — loop 측 typestate
/// `P` 가 routing task / channel 까지 *깊은 generic 침투 안 함*.
///
/// # 예시 (mock CommitSaver — 컴파일 확인용)
///
/// ```rust,no_run
/// use std::sync::Arc;
///
/// use async_trait::async_trait;
/// use fug_kernel::CommitSaver;
/// use fug_types::{AgentMessage, Committed, NoCustom};
///
/// struct AlwaysOk;
///
/// #[async_trait]
/// impl CommitSaver<NoCustom> for AlwaysOk {
///     async fn save(
///         &self,
///         _commit: &Committed<AgentMessage<NoCustom>>,
///     ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///         Ok(())
///     }
/// }
///
/// let _saver: Arc<dyn CommitSaver<NoCustom>> = Arc::new(AlwaysOk);
/// ```
#[async_trait]
pub trait CommitSaver<C: CustomMsg>: Send + Sync {
    /// 한 commit 메시지를 (호출자 측 어딘가에) 저장. routing task 의 *commits arm
    /// + drain-before-outcome + events Closed drain* 의 3 자리에서 호출.
    async fn save(
        &self,
        commit: &Committed<AgentMessage<C>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
}

/// `Persister<C>` concrete impl 을 `CommitSaver<C>` 로 어댑팅.
///
/// **외부 사용자 직접 구성 의도 없음** — mode builder 의 `.persister(...) +
/// .session_id(...)` chain 결과로 *build 시점 자동 조립*. 외부 직접 생성은
/// *uninstantiated builder pattern* 우회라 권장 안 함.
///
/// `(persister, session_id)` 쌍을 *함께 보유* — adapter 가 *session_id 의 단일
/// 보관 자리*. builder 의 `.session_id(...)` 가 build 시점에 *본 adapter 로 옮겨감*.
///
/// `C` 는 `P: Persister<C>` 의 generic bound 안에만 등장 → struct field 어디에도
/// C 직접 사용 자리 없음. Rust unused-generic-param rule (E0392) 충족을 위해
/// `PhantomData<fn(C) -> C>` 사용 — variance/auto-trait 영향 최소 (순수 type
/// marker).
///
/// # 예시
///
/// ```rust,no_run
/// use std::sync::Arc;
///
/// use async_trait::async_trait;
/// use fug_kernel::{CommitSaver, Persister, PersisterCommitSaver};
/// use fug_types::{AgentMessage, Committed, NoCustom, Partial, SessionId};
///
/// # async fn flow<P>(persister: P) where P: Persister<NoCustom> + Send + Sync + 'static {
/// let session = SessionId("audit_2026_05".into());
/// let saver: Arc<dyn CommitSaver<NoCustom>> =
///     Arc::new(PersisterCommitSaver::new(persister, session));
///
/// let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
/// let _ = saver.save(&commit).await;
/// # }
/// ```
pub struct PersisterCommitSaver<P, C> {
    persister: P,
    session_id: SessionId,
    _phantom: PhantomData<fn(C) -> C>,
}

impl<P, C> PersisterCommitSaver<P, C> {
    /// 새 saver — `(persister, session_id)` 쌍을 lock.
    pub fn new(persister: P, session_id: SessionId) -> Self {
        Self {
            persister,
            session_id,
            _phantom: PhantomData,
        }
    }
}

#[async_trait]
impl<P, C> CommitSaver<C> for PersisterCommitSaver<P, C>
where
    P: Persister<C> + Send + Sync + 'static,
    C: CustomMsg,
{
    async fn save(
        &self,
        commit: &Committed<AgentMessage<C>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.persister
            .save(&self.session_id, commit)
            .await
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fug_types::{NoCustom, Partial};

    /// Persister<C> 가 *dyn-compatible* (object-safe) — routing task 가
    /// `Arc<dyn Persister<C>>` 로 들고 다닐 수 있어야 함. *호출* 만 의미 있음.
    fn assert_dyn_compatible(_persister: &dyn Persister<NoCustom, Error = std::io::Error>) {}

    struct DummyPersister;

    #[derive(Debug, thiserror::Error)]
    #[error("dummy never errors")]
    struct DummyError;

    #[async_trait]
    impl Persister<NoCustom> for DummyPersister {
        type Error = DummyError;

        async fn save(
            &self,
            _session_id: &SessionId,
            _commit: &Committed<AgentMessage<NoCustom>>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        async fn load_session(
            &self,
            _session_id: &SessionId,
        ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn dummy_persister_save_and_load_round_trip() {
        // arrange
        let persister = DummyPersister;
        let session = SessionId("s_1".into());
        let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

        // act
        persister
            .save(&session, &commit)
            .await
            .expect("save ok");
        let loaded = persister
            .load_session(&session)
            .await
            .expect("load ok");

        // assert — dummy 는 빈 vec 반환.
        assert!(loaded.is_empty());
    }

    #[test]
    fn no_persister_is_unit_marker() {
        // arrange + act
        let _marker = NoPersister;

        // assert — *Persister<C> 안 impl* 인 점이 본 test 의 의미.
        // routing task 가 Option 으로 None 분기 처리 = 본 결정의 표현.
    }

    /// `assert_dyn_compatible` 가 *Error type 다른* persister 도 dyn 으로 받음을
    /// runtime 호출로 확인.
    struct IoErrPersister;

    #[async_trait]
    impl Persister<NoCustom> for IoErrPersister {
        type Error = std::io::Error;

        async fn save(
            &self,
            _session_id: &SessionId,
            _commit: &Committed<AgentMessage<NoCustom>>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        async fn load_session(
            &self,
            _session_id: &SessionId,
        ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn persister_dyn_compatibility_runtime_exercise() {
        // arrange — IoErrPersister (Error = std::io::Error). io::Error 도 dyn-compat
        // 만족 자리.
        let persister = IoErrPersister;
        let session = SessionId("dyn_test".into());
        let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

        // act — assert_dyn_compatible 호출 + save/load 도 dyn 으로 호출되어
        // 의미 있는 runtime exercise.
        assert_dyn_compatible(&persister);
        let dyn_p: &dyn Persister<NoCustom, Error = std::io::Error> = &persister;
        dyn_p.save(&session, &commit).await.expect("save ok");
        let loaded = dyn_p.load_session(&session).await.expect("load ok");

        // assert
        assert!(loaded.is_empty());
    }

    // ─── CommitSaver / PersisterCommitSaver ─────────────────────────

    /// `CommitSaver<C>` 도 dyn-compatible — routing task 가
    /// `Arc<dyn CommitSaver<C>>` 로 들고 다닐 수 있어야 함.
    fn assert_commit_saver_dyn_compatible(_s: &dyn CommitSaver<NoCustom>) {}

    #[tokio::test]
    async fn persister_commit_saver_round_trip_saves_via_inner_persister() {
        // arrange — DummyPersister + session 보유한 saver.
        let saver = PersisterCommitSaver::new(DummyPersister, SessionId("s_1".into()));
        let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

        // act — saver.save() 가 inner.save(session_id, commit) 위임.
        let result = saver.save(&commit).await;

        // assert — dummy 라 Ok, 위임 경로 자체 검증.
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn persister_commit_saver_erases_inner_error_to_box_dyn() {
        // arrange — 항상 실패하는 FailingPersister + 자기 thiserror enum.
        struct FailingPersister;

        #[derive(Debug, thiserror::Error)]
        #[error("intentional fail")]
        struct FailErr;

        #[async_trait]
        impl Persister<NoCustom> for FailingPersister {
            type Error = FailErr;

            async fn save(
                &self,
                _session_id: &SessionId,
                _commit: &Committed<AgentMessage<NoCustom>>,
            ) -> Result<(), Self::Error> {
                Err(FailErr)
            }

            async fn load_session(
                &self,
                _session_id: &SessionId,
            ) -> Result<Vec<Committed<AgentMessage<NoCustom>>>, Self::Error> {
                Ok(Vec::new())
            }
        }

        let saver = PersisterCommitSaver::new(FailingPersister, SessionId("s".into()));
        let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

        // act
        let result = saver.save(&commit).await;

        // assert — Err 가 Box<dyn Error> 로 type-erase 되어 메시지만 보존.
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("intentional fail"),
            "expected erased error message to contain 'intentional fail', got: {err}",
        );
    }

    #[tokio::test]
    async fn commit_saver_dyn_dispatch_via_arc() {
        // arrange — Arc<dyn CommitSaver<NoCustom>> 로 *type erase* 한 saver.
        use std::sync::Arc;
        let saver: Arc<dyn CommitSaver<NoCustom>> =
            Arc::new(PersisterCommitSaver::new(DummyPersister, SessionId("s".into())));
        let commit = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();

        // act — dyn-compatible 확인 + dispatch.
        assert_commit_saver_dyn_compatible(&*saver);
        let result = saver.save(&commit).await;

        // assert
        assert!(result.is_ok());
    }
}
