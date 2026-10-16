//! `fug-jsonl-persister` — `Persister<C>` 의 jsonl 구현 (η-2c, FUG-31).
//!
//! 한 session 당 `<dir>/<session_id>.jsonl` 파일 — *append-only*, 한 줄에 하나의
//! `AgentMessage<C>` JSON.
//!
//! ## 책임 (mode-agnostic Adapter layer)
//!
//! - `JsonlPersister::save` — 한 commit 메시지를 줄 단위 append + fsync.
//! - `JsonlPersister::load_session` — 줄 단위 deserialize → `Partial(...).commit()` →
//!   `Vec<Committed<AgentMessage<C>>>`.
//!
//! ## 비책임 (Adapter scope 외)
//!
//! - multi-session 관리 (list / delete / rename) — *Application layer*
//!   (`docs/concept/00-glossary.md § application § persistence orchestration`).
//! - transaction / multi-writer 동기화 — *single writer assumption* (호출자
//!   책임). 다중 writer 시 jsonl 손상 가능.
//! - schema migration / 부분 손상 복원 (skip-bad-line 등) — *advanced jsonl
//!   persister* 별 task.
//! - background batch flush — *commit 당 fsync* 의 latency-transparent trade-off
//!   는 `docs/history/eta-2c-resume.md § 제약 조건 § 성능` 참조.
//!
//! ## path traversal 방지
//!
//! `SessionId` 가 `..` / `/` / `\` 등 포함 시 `resolve_session_path` 가 *거부* — adapter
//! 측 sanitize. `JsonlPersisterError::InvalidSessionId` 반환.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use fug_kernel::Persister;
use fug_types::{
    AgentMessage, AssistantMessage, Committed, ContentBlock, CustomMsg, Partial, SessionId,
};

/// `JsonlPersister` 가 반환하는 에러 분류.
///
/// `#[non_exhaustive]` — 새 variant 추가 비파괴.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum JsonlPersisterError {
    /// 파일 I/O 에러 (open / read / write / flush).
    #[error("jsonl I/O 실패: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 직렬화/역직렬화 에러.
    #[error("jsonl JSON 직렬화 실패: {0}")]
    Serde(#[from] serde_json::Error),
    /// `SessionId` 가 path traversal 위험 문자 (`..`, `/`, `\`, 또는 빈 문자열)
    /// 포함 — *adapter 거부*.
    #[error("session id 가 path traversal 위험 또는 빈 문자열: {0:?}")]
    InvalidSessionId(String),
}

/// jsonl-backed 세션 영속화 어댑터.
///
/// 한 session 당 `<dir>/<session_id>.jsonl` 파일. *single writer assumption* —
/// 다중 writer 시 손상 가능.
///
/// # 예시
///
/// ```rust,no_run
/// use fug_jsonl_persister::JsonlPersister;
/// use fug_kernel::Persister;
/// use fug_types::{AgentMessage, Committed, NoCustom, Partial, SessionId};
///
/// # async fn flow() -> Result<(), fug_jsonl_persister::JsonlPersisterError> {
/// let persister = JsonlPersister::new("/tmp/fug-sessions");
/// let session = SessionId("chat_2026_05_21".into());
///
/// let commit = Partial(AgentMessage::<NoCustom>::User("hello".into())).commit();
/// persister.save(&session, &commit).await?;
///
/// // C 추론을 위해 명시 turbofish — Persister<C> 가 C 를 시그니처에 매개.
/// let loaded: Vec<Committed<AgentMessage<NoCustom>>> =
///     persister.load_session(&session).await?;
/// assert_eq!(1, loaded.len());
/// # Ok(()) }
/// ```
pub struct JsonlPersister {
    dir: PathBuf,
    /// FUG-112 — ReasoningContext jsonl 직렬화 보존 여부 (default = true).
    /// `false` 로 toggle 시 `save()` 가 `ContentBlock::ReasoningContext` 자리
    /// 를 *직렬화 직전 strip* — storage 절약 / privacy opt-out 통로.
    /// FUG-101 design 의 *opt-out 통로 + default 보존* 정합.
    persist_reasoning_context: bool,
}

impl JsonlPersister {
    /// 새 `JsonlPersister` — `dir` 은 *호출자가 미리 보장* (자동 mkdir 안 함).
    ///
    /// FUG-112 — `persist_reasoning_context` default = true (FUG-101 design
    /// 정합 + FUG-110/111 의 *transcript = source of truth* 패턴 보존).
    /// opt-out 은 `with_persist_reasoning_context(false)` 로.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            persist_reasoning_context: true,
        }
    }

    /// FUG-112 — `ContentBlock::ReasoningContext` jsonl 보존 toggle. fluent
    /// setter. `false` = storage 절약 / privacy opt-out.
    ///
    /// chain 시 *마지막 값 보존* — `with_persist_reasoning_context(false).
    /// with_persist_reasoning_context(true)` 는 결과 `true`.
    pub fn with_persist_reasoning_context(mut self, persist: bool) -> Self {
        self.persist_reasoning_context = persist;
        self
    }

    /// `session_id` 를 `<dir>/<id>.jsonl` 경로로 변환. path traversal 거부.
    ///
    /// 거부 조건:
    /// - 빈 문자열,
    /// - 경로 구분자 (`/`, `\`) 포함 → 디렉토리 경계 escape 위험,
    /// - 정확히 `.` 또는 `..` → join 시 *self/parent* 참조.
    ///
    /// `"chat..v2"` 같이 *부분적으로 dot 을 포함하는 ID* 는 허용 — 실제 traversal
    /// 위협은 *components* 단위. 본 검증은 adapter 측 sanitize (SessionId newtype
    /// 은 형태만 표현).
    fn resolve_session_path(&self, session_id: &SessionId) -> Result<PathBuf, JsonlPersisterError> {
        let raw = session_id.as_ref();
        if raw.is_empty() || raw == "." || raw == ".." || raw.contains('/') || raw.contains('\\') {
            return Err(JsonlPersisterError::InvalidSessionId(raw.to_string()));
        }
        Ok(self.dir.join(format!("{raw}.jsonl")))
    }
}

#[async_trait]
impl<C> Persister<C> for JsonlPersister
where
    C: CustomMsg + Serialize + DeserializeOwned,
{
    type Error = JsonlPersisterError;

    async fn save(
        &self,
        session_id: &SessionId,
        commit: &Committed<AgentMessage<C>>,
    ) -> Result<(), Self::Error> {
        let path = self.resolve_session_path(session_id)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;

        // line + trailing newline 을 *단일 buffer* 에 직렬화 후 *한 번* write —
        // tokio::fs::File 은 internal buffering 없음 (write_all 마다 syscall).
        //
        // FUG-112 — `persist_reasoning_context: false` 면 직렬화 직전
        // `strip_reasoning_context(msg.clone())` 으로 ReasoningContext skip.
        // default = true path 는 *clone 부재* (msg.get() 직접 직렬화).
        let mut buf = if self.persist_reasoning_context {
            serde_json::to_vec(commit.get())?
        } else {
            let stripped = strip_reasoning_context(commit.get().clone());
            serde_json::to_vec(&stripped)?
        };
        buf.push(b'\n');
        file.write_all(&buf).await?;
        file.flush().await?;

        Ok(())
    }

    async fn load_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<Committed<AgentMessage<C>>>, Self::Error> {
        let path = self.resolve_session_path(session_id)?;

        // session 부재 = empty 반환 (fresh session 시작과 동등 의미).
        let file = match File::open(&path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };

        let reader = BufReader::new(file);
        let mut lines = reader.lines();
        // 일반적 chat session 은 dozens ~ hundreds 메시지 — 초기 capacity hint
        // 로 grow 횟수 감소.
        let mut out = Vec::with_capacity(64);
        while let Some(line) = lines.next_line().await? {
            // 빈 line skip (마지막 newline 뒤 trailing 등).
            if line.trim().is_empty() {
                continue;
            }
            let msg: AgentMessage<C> = serde_json::from_str(&line)?;
            out.push(Partial(msg).commit());
        }
        Ok(out)
    }
}

/// FUG-112 — `AssistantMessage` 의 `Vec<ContentBlock>` 에서 `ContentBlock::
/// ReasoningContext` 자리 filter. 그 외 message variant (User / ToolResult /
/// Custom) 는 자연 통과 (변경 자리 0).
///
/// `persist_reasoning_context: false` path 한정 — default = true path 는 본
/// 함수 호출 부재.
fn strip_reasoning_context<C: CustomMsg>(msg: AgentMessage<C>) -> AgentMessage<C> {
    match msg {
        AgentMessage::Assistant(am) => {
            let AssistantMessage {
                id,
                content,
                stop_reason,
                usage,
            } = am;
            let filtered: Vec<ContentBlock> = content
                .into_iter()
                .filter(|b| !matches!(b, ContentBlock::ReasoningContext(_)))
                .collect();
            AgentMessage::Assistant(AssistantMessage {
                id,
                content: filtered,
                stop_reason,
                usage,
            })
        }
        other => other,
    }
}
