//! skill `output_limits:` frontmatter 의 typed view + cap 매칭 + spill to file
//! (FUG-64).
//!
//! `SkillOutputLimitsBehavior` = `ChatBehavior::after_tool` slot 의 *cap 매칭 +
//! spill 트리거* 자리 (FUG-63 `SkillPolicyBehavior` / FUG-67 `SkillPermissionHandle`
//! 패턴 정합 — 세 번째 sub-behavior 합류).
//!
//! 자리 분리 (D6 (A) 정합):
//! - [`OutputLimits`] = *순수 데이터 타입* (parser 가 build, behavior 가 cap 결정 자리에서 lookup)
//! - [`SkillOutputLimitsBehavior`] = *invariant 강제 자리* (`after_tool` 안 cap 비교 + spill + override)
//! - [`SkillOutputLimitsHandle`] = *Application 측 activate / deactivate 트리거* (RunLoop wiring 자리, commit 5)
//! - `(behavior, handle)` 쌍 [`SkillOutputLimitsBehavior::new`] — `SkillPolicyBehavior::new` 패턴 정합
//!
//! D9 — `active=None` 시 모든 tool passthrough (cap 미적용). `Some(limits)` 진입 +
//! `cap_for(tool_name) = Some(cap)` + `serialized.len() > cap` 자리만 spill + override.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fug_kernel::HookCtx;
use fug_loop::chat::ChatBehavior;
use fug_types::{NoCustom, SessionId, ToolResult, ToolResultOverride};
use serde_json::Value;
use tokio::sync::RwLock;

/// `$TMPDIR/fug-{session_id}/` 디렉토리의 prefix — sweep 자리에서 *fug 의 spill
/// 디렉토리만* 필터링하는 패턴.
const SPILL_DIR_PREFIX: &str = "fug-";

/// 7-day = 7 × 24 × 3600 초 — `sweep_stale_dirs` 의 기본 max_age (D9 정합).
pub const STALE_DIR_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// skill frontmatter `output_limits:` 의 typed view.
///
/// - `default: Some(bytes)` — 모든 tool 에 적용되는 fallback cap. `per_tool` 가
///   override 자리.
/// - `default: None` — fallback 부재 (cap 미명시 tool 은 passthrough).
/// - `per_tool` — tool name → bytes 명시 override. builtin (`bash` / `read` /
///   `write` / `edit`) + MCP tool name 모두 키로 자연.
///
/// 빈 `OutputLimits::default()` (`default = None` + `per_tool` empty) → 모든 tool
/// passthrough.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputLimits {
    /// 모든 tool 의 fallback cap (bytes). `per_tool` 가 명시 override 자리.
    pub default: Option<usize>,
    /// tool name 별 cap 명시 override (bytes). `default` 위 우선 적용.
    pub per_tool: HashMap<String, usize>,
}

impl OutputLimits {
    /// 외부 사용자 / test fixture 자리 — `#[non_exhaustive]` 우회 + 명시 의도.
    pub fn new(default: Option<usize>, per_tool: HashMap<String, usize>) -> Self {
        Self { default, per_tool }
    }

    /// `tool_name` 에 적용될 cap (bytes) — `per_tool` 가 `default` 위 override.
    ///
    /// 둘 다 부재 시 `None` (= passthrough — behavior 측 cap 매칭 자리에서 *override
    /// 0* 결정 자리).
    pub fn cap_for(&self, tool_name: &str) -> Option<usize> {
        self.per_tool.get(tool_name).copied().or(self.default)
    }
}

/// skill turn 동안 *tool 결과 size cap* 강제 (FUG-64 D6). [`ChatBehavior::after_tool`]
/// slot 에서 `serialized.len() > cap` 인 자리만 spill to file + LLM 측 truncate
/// override.
///
/// 외부 생성 자리 = [`SkillOutputLimitsBehavior::new`] 만 (handle 동시 생성).
pub struct SkillOutputLimitsBehavior {
    active: Arc<RwLock<Option<OutputLimits>>>,
    session_dir: PathBuf,
}

/// `SkillOutputLimitsBehavior` 의 Application 측 핸들 — RunLoop 가 skill dispatch
/// 시점 [`activate`] / [`deactivate`] 호출. `Clone` 가능 — RunLoop 의 여러 경로
/// (dispatch_skill / 다른 `/skill:` 진입 dispatch) 가 동일 state 공유.
///
/// [`activate`]: SkillOutputLimitsHandle::activate
/// [`deactivate`]: SkillOutputLimitsHandle::deactivate
#[derive(Clone)]
pub struct SkillOutputLimitsHandle {
    active: Arc<RwLock<Option<OutputLimits>>>,
}

impl SkillOutputLimitsBehavior {
    /// `(SkillOutputLimitsBehavior, SkillOutputLimitsHandle)` 쌍 생성 —
    /// `SkillPolicyBehavior::new` / `SkillPermissionHandle::new` 패턴 정합. 초기
    /// state = `None` (= cap 미적용, 기존 동작 보존).
    ///
    /// `session_dir` = `$TMPDIR/fug-{session_id}/` (D8). lazy 생성 — spill 발생 시
    /// 첫 호출에서 `create_dir_all` (skill 없이 끝나는 세션은 디렉토리 부재 그대로).
    #[must_use]
    pub fn new(session_id: &SessionId) -> (Self, SkillOutputLimitsHandle) {
        let session_dir = tmp_root().join(format!("{SPILL_DIR_PREFIX}{}", session_id.0));
        let active = Arc::new(RwLock::new(None));
        (
            Self {
                active: active.clone(),
                session_dir,
            },
            SkillOutputLimitsHandle { active },
        )
    }

    /// spill 디렉토리 자리 — `RunLoop::shutdown` 의 `cleanup_session_dir` 호출
    /// 자리 reference. (commit 5 가 `SessionId` 로 재구성 — 본 메서드는 *test 자리*
    /// 와 *명시 reference* 목적만)
    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }
}

impl SkillOutputLimitsHandle {
    /// skill 의 `output_limits:` 필드 진입 — *cap* 활성화. 후속 `after_tool` 호출
    /// 자리에서 cap 매칭 진입.
    pub async fn activate(&self, limits: OutputLimits) {
        let mut guard = self.active.write().await;
        *guard = Some(limits);
    }

    /// skill 종료 시 — *cap* 비활성화 (passthrough 복원). RunLoop 가 다른
    /// `/skill:` *진입 시* *새 frontmatter `output_limits:` 부재* 면
    /// `apply_skill_output_limits_decision (None)` 분기 *자동* 호출 (FUG-92).
    pub async fn deactivate(&self) {
        let mut guard = self.active.write().await;
        *guard = None;
    }
}

#[async_trait]
impl ChatBehavior<NoCustom> for SkillOutputLimitsBehavior {
    async fn after_tool(
        &self,
        tool_name: &str,
        result: &ToolResult<Value>,
        _ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        let guard = self.active.read().await;
        let limits = guard.as_ref()?;
        let cap = limits.cap_for(tool_name)?;
        let serialized = result.details.to_string();
        if serialized.len() <= cap {
            return None;
        }
        let spill = spill_write(&self.session_dir, tool_name, &result.call_id.0, &serialized);
        Some(build_override(&serialized, cap, spill, result.is_error))
    }
}

/// `after_tool` 의 *spill 결과 → override 조립* 자리 helper. spill 성공 시
/// marker 에 파일 경로 포함, 실패 시 warn (eprintln) + `spill unavailable` marker
/// (D10 정합 — cap 자체는 유효, spill 만 fallback). 두 경우 모두 head + tail keep
/// + custom marker truncate 적용.
fn build_override(
    serialized: &str,
    cap: usize,
    spill: std::io::Result<PathBuf>,
    is_error: bool,
) -> ToolResultOverride {
    let head = cap / 2;
    let tail = cap - head;
    let marker = match &spill {
        Ok(path) => format!("full output at {}", path.display()),
        Err(err) => {
            eprintln!("warn: spill failed: {err}");
            "spill unavailable".to_string()
        }
    };
    let truncated = truncate_with_marker(serialized, head, tail, &marker);
    ToolResultOverride {
        details: Value::String(truncated).to_string(),
        is_error,
    }
}

/// `$TMPDIR` 의 일관 자리 — `std::env::temp_dir()` wrapper. test 자리에서 mock
/// 진입 자리 *0* (단위 test 는 명시 `session_dir` PathBuf 보유, sweep test 는
/// `TempDir` 직접 사용).
pub fn tmp_root() -> PathBuf {
    std::env::temp_dir()
}

/// spill 자리 — `{session_dir}/{tool_name}-{call_id_sanitized}.log` 에 *전체
/// serialized* 결과 write. 디렉토리 부재 시 `create_dir_all`.
///
/// D4 정합 — `call_id` 가 *call 마다 unique* + 충돌 0. path-unsafe char
/// (`/`, `\`, `..`) 는 `sanitize_filename` 으로 `_` 치환.
///
/// # Errors
///
/// 디렉토리 생성 / 파일 write 실패 시 `std::io::Error` 반환 — caller
/// (`after_tool`) 가 warn + truncate-only fallback 결정.
pub fn spill_write(
    session_dir: &Path,
    tool_name: &str,
    call_id: &str,
    content: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(session_dir)?;
    let safe_tool = sanitize_filename(tool_name);
    let safe_call = sanitize_filename(call_id);
    let path = session_dir.join(format!("{safe_tool}-{safe_call}.log"));
    std::fs::write(&path, content)?;
    Ok(path)
}

/// session 종료 자리 — `RunLoop::shutdown` 의 cleanup 자리. 디렉토리 부재 시
/// silent (idempotent — NotFound 흡수).
///
/// # Errors
///
/// `remove_dir_all` 실패 (in-use 등) 시 `std::io::Error` 반환 — caller 가 warn
/// 처리. cleanup 은 best-effort.
pub fn cleanup_session_dir(session_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(session_dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// 앱 시작 자리 — `$TMPDIR` 안 `fug-*` prefix 디렉토리 중 mtime `max_age` 초과
/// 자리 삭제 (D9 — crash orphan 정리). 실패 silent (best-effort, 다음 시작 시
/// 재시도 자연).
///
/// `$TMPDIR` 자체 read 실패 → silent 종료 (예: permission). 개별 entry 실패도
/// silent — sweep 의 invariant 는 *과거 자리 영구 잔존 안 함* 수준 (실시간 0 보장
/// 아님).
pub fn sweep_stale_dirs(tmp_root: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(tmp_root) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with(SPILL_DIR_PREFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(mtime) else {
            continue;
        };
        if age >= max_age {
            let _ = std::fs::remove_dir_all(entry.path()); // best-effort
        }
    }
}

/// path-unsafe char (`/`, `\`, `..`) → `_` 치환. tool_name / call_id 의 LLM 측
/// 신뢰 자리 (외부 source) 보호선.
fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' || c == '\0' {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .replace("..", "_")
}

/// `content` 의 head + tail bytes 만 keep, 가운데를 custom marker 로 교체. UTF-8
/// char boundary 정합 — `&str` 의 boundary 자리만 slice 자리. `fug-tools` 의
/// `truncate_head_tail` 패턴 정합, 단 *marker 가 동적* (spill 경로 포함) 라 local
/// helper 자리.
fn truncate_with_marker(content: &str, head_bytes: usize, tail_bytes: usize, marker: &str) -> String {
    if content.len() <= head_bytes + tail_bytes {
        return content.to_string();
    }
    let head_end = floor_char_boundary(content, head_bytes);
    let tail_start = ceil_char_boundary(content, content.len().saturating_sub(tail_bytes));
    let omitted = tail_start - head_end;
    format!(
        "{}\n[... {omitted} bytes omitted, {marker} ...]\n{}",
        &content[..head_end],
        &content[tail_start..],
    )
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let idx = idx.min(s.len());
    let mut i = idx;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let idx = idx.min(s.len());
    let mut i = idx;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use fug_types::ToolCallId;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn sample_session_id() -> SessionId {
        SessionId("test_session".to_string())
    }

    fn sample_result(call_id: &str, value: Value) -> ToolResult<Value> {
        ToolResult {
            call_id: ToolCallId(call_id.to_string()),
            details: value,
            is_error: false,
        }
    }

    /// 테스트 격리 자리 — `TempDir` 를 session_dir 로 직접 주입한 behavior.
    fn behavior_with_dir(dir: PathBuf) -> (SkillOutputLimitsBehavior, SkillOutputLimitsHandle) {
        let active = Arc::new(RwLock::new(None));
        (
            SkillOutputLimitsBehavior {
                active: active.clone(),
                session_dir: dir,
            },
            SkillOutputLimitsHandle { active },
        )
    }

    // ---- OutputLimits::cap_for ----

    #[test]
    fn cap_for_per_tool_takes_priority_over_default() {
        // arrange — default=100 + per_tool {bash=200}.
        let mut per_tool = HashMap::new();
        per_tool.insert("bash".to_string(), 200);
        let limits = OutputLimits::new(Some(100), per_tool);

        // act + assert — bash 는 per_tool, read 는 default fallback.
        assert_eq!(Some(200), limits.cap_for("bash"));
        assert_eq!(Some(100), limits.cap_for("read"));
    }

    #[test]
    fn cap_for_returns_default_when_per_tool_absent() {
        let limits = OutputLimits::new(Some(50), HashMap::new());
        assert_eq!(Some(50), limits.cap_for("anything"));
    }

    #[test]
    fn cap_for_returns_per_tool_when_default_absent() {
        let mut per_tool = HashMap::new();
        per_tool.insert("read".to_string(), 500);
        let limits = OutputLimits::new(None, per_tool);
        assert_eq!(Some(500), limits.cap_for("read"));
        assert_eq!(None, limits.cap_for("bash"));
    }

    #[test]
    fn cap_for_returns_none_when_both_absent() {
        let limits = OutputLimits::default();
        assert_eq!(None, limits.cap_for("anything"));
    }

    #[test]
    fn cap_for_mcp_tool_name_key_returns_per_tool_cap() {
        let mut per_tool = HashMap::new();
        per_tool.insert("read_file".to_string(), 102_400);
        let limits = OutputLimits::new(None, per_tool);
        assert_eq!(Some(102_400), limits.cap_for("read_file"));
    }

    // ---- SkillOutputLimitsBehavior::after_tool ----

    #[tokio::test]
    async fn skill_output_limits_default_state_passes_through() {
        // arrange — new() 직후 active=None.
        let (behavior, _handle) = SkillOutputLimitsBehavior::new(&sample_session_id());
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = sample_result("c1", json!({"out": "ok"}));

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — None = passthrough (cap 미적용).
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_output_limits_activate_under_cap_passes_through() {
        // arrange — default=1KB cap, 작은 result.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let limits = OutputLimits::new(Some(1024), HashMap::new());
        handle.activate(limits).await;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = sample_result("c1", json!({"out": "tiny"}));

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — cap 내, override 0.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_output_limits_activate_over_cap_spills_and_overrides() {
        // arrange — default=100B cap, 큰 result (1KB).
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let limits = OutputLimits::new(Some(100), HashMap::new());
        handle.activate(limits).await;
        let large = "x".repeat(1024);
        let result = sample_result("c_big", json!({"out": large}));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — override 발사, spill 파일 존재, 파일 내용 = 전체 serialized.
        let over = decision.expect("override expected");
        assert!(!over.is_error);
        let spill_path = tmp.path().join("bash-c_big.log");
        assert!(spill_path.exists(), "spill file missing: {spill_path:?}");
        let spilled = std::fs::read_to_string(&spill_path).expect("read spill");
        // serialized = JSON serialize of details (즉 result.details.to_string()).
        assert_eq!(result.details.to_string(), spilled);
        // override.details 는 `Value::String(truncated).to_string()` — 즉 JSON
        // string literal. 내용에 spill 경로가 marker 로 포함.
        assert!(
            over.details.contains("bytes omitted"),
            "details missing marker: {}",
            over.details,
        );
        assert!(
            over.details.contains(spill_path.to_string_lossy().as_ref()),
            "details missing spill path: {}",
            over.details,
        );
    }

    #[tokio::test]
    async fn skill_output_limits_per_tool_cap_overrides_default() {
        // arrange — default=10B + bash=10KB. bash 500B result → passthrough.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let mut per_tool = HashMap::new();
        per_tool.insert("bash".to_string(), 10 * 1024);
        let limits = OutputLimits::new(Some(10), per_tool);
        handle.activate(limits).await;
        let result = sample_result("c1", Value::String("x".repeat(500)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — per_tool 가 default 위 override → cap 내 → passthrough.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_output_limits_tool_not_listed_and_no_default_passes_through() {
        // arrange — per_tool={bash=10B} + default 부재. read 큰 result → passthrough.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let mut per_tool = HashMap::new();
        per_tool.insert("bash".to_string(), 10);
        let limits = OutputLimits::new(None, per_tool);
        handle.activate(limits).await;
        let result = sample_result("c1", Value::String("x".repeat(1024)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let decision = behavior.after_tool("read", &result, &ctx).await;

        // assert — cap 부재 → passthrough.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_output_limits_deactivate_restores_passthrough() {
        // arrange — activate (10B cap) → deactivate → 큰 result.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let limits = OutputLimits::new(Some(10), HashMap::new());
        handle.activate(limits).await;
        handle.deactivate().await;
        let result = sample_result("c1", Value::String("x".repeat(1024)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — deactivate 후 모든 result passthrough.
        assert_eq!(None, decision);
    }

    #[tokio::test]
    async fn skill_output_limits_handle_clone_shares_state() {
        // arrange — handle clone, 한쪽에서 activate.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle1) = behavior_with_dir(tmp.path().to_path_buf());
        let handle2 = handle1.clone();
        let limits = OutputLimits::new(Some(10), HashMap::new());
        handle2.activate(limits).await;
        let result = sample_result("c1", Value::String("x".repeat(1024)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act — handle1 의 *동일 state* 가 behavior 에 반영.
        let decision = behavior.after_tool("bash", &result, &ctx).await;
        drop(handle2);

        // assert — Arc 공유 → cap 적용 (override 발사).
        assert!(decision.is_some());

        // act 2 — handle1 통해 deactivate 도 동일 state 접근.
        handle1.deactivate().await;
        let decision_after = behavior.after_tool("bash", &result, &ctx).await;
        assert_eq!(None, decision_after);
    }

    #[tokio::test]
    async fn after_tool_with_mcp_tool_name_applies_cap() {
        // arrange — MCP tool name (`read_file`) 키 + 큰 응답.
        let tmp = TempDir::new().expect("tmpdir");
        let (behavior, handle) = behavior_with_dir(tmp.path().to_path_buf());
        let mut per_tool = HashMap::new();
        per_tool.insert("read_file".to_string(), 50);
        let limits = OutputLimits::new(None, per_tool);
        handle.activate(limits).await;
        let result = sample_result("c_mcp", Value::String("x".repeat(1024)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let decision = behavior.after_tool("read_file", &result, &ctx).await;

        // assert — MCP tool name 도 cap 적용 + spill 파일 존재 (M6 정합).
        assert!(decision.is_some());
        assert!(tmp.path().join("read_file-c_mcp.log").exists());
    }

    #[tokio::test]
    async fn after_tool_spill_write_failure_falls_back_to_truncate_only() {
        // arrange — session_dir 를 *unwritable 자리* (이미 파일 존재, create_dir_all
        // 실패 자리) 로 강제.
        let tmp = TempDir::new().expect("tmpdir");
        let bad_dir = tmp.path().join("blocking_file");
        std::fs::write(&bad_dir, b"blocker").expect("create blocker file");
        let (behavior, handle) = behavior_with_dir(bad_dir);
        let limits = OutputLimits::new(Some(100), HashMap::new());
        handle.activate(limits).await;
        let result = sample_result("c1", Value::String("x".repeat(1024)));
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act — spill 실패 → truncate-only fallback.
        let decision = behavior.after_tool("bash", &result, &ctx).await;

        // assert — override 발사 (cap 자체는 유효), marker 가 `spill unavailable`.
        let over = decision.expect("override expected even on spill failure");
        assert!(
            over.details.contains("spill unavailable"),
            "expected spill unavailable marker, got: {}",
            over.details,
        );
    }

    // ---- spill_write ----

    #[test]
    fn spill_write_creates_directory_and_file_with_content() {
        // arrange — session_dir 부재.
        let tmp = TempDir::new().expect("tmpdir");
        let session_dir = tmp.path().join("fug-abc");
        assert!(!session_dir.exists());

        // act
        let path = spill_write(&session_dir, "bash", "c1", "content").expect("write");

        // assert — 디렉토리 생성 + 파일 write + 반환 경로 정합.
        assert!(session_dir.exists());
        assert_eq!(session_dir.join("bash-c1.log"), path);
        assert_eq!("content", std::fs::read_to_string(&path).expect("read"));
    }

    #[test]
    fn spill_write_sanitizes_unsafe_chars_in_tool_and_call_id() {
        // arrange — call_id 에 path traversal 시도 + slash.
        let tmp = TempDir::new().expect("tmpdir");
        let session_dir = tmp.path().join("fug-sane");

        // act
        let path = spill_write(&session_dir, "bash", "../escape", "x").expect("write");

        // assert — `..` → `_`, slash 도 sanitize.
        let name = path.file_name().expect("file name").to_string_lossy();
        assert!(!name.contains(".."), "filename leaks `..`: {name}");
        assert!(!name.contains('/'), "filename leaks `/`: {name}");
    }

    #[test]
    fn spill_write_returns_io_error_when_session_dir_is_blocked_by_file() {
        // arrange — session_dir 자리에 *파일* 이 존재 (디렉토리 생성 실패 자리).
        let tmp = TempDir::new().expect("tmpdir");
        let blocker = tmp.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("write blocker");

        // act
        let result = spill_write(&blocker, "bash", "c1", "content");

        // assert — io::Error 반환 (caller fallback 자리).
        assert!(result.is_err());
    }

    // ---- cleanup_session_dir ----

    #[test]
    fn cleanup_session_dir_removes_existing_directory_and_returns_ok() {
        // arrange — 디렉토리 + 파일 1개.
        let tmp = TempDir::new().expect("tmpdir");
        let dir = tmp.path().join("fug-cleanup");
        std::fs::create_dir_all(&dir).expect("create");
        std::fs::write(dir.join("a.log"), b"x").expect("write");

        // act
        cleanup_session_dir(&dir).expect("ok");

        // assert
        assert!(!dir.exists());
    }

    #[test]
    fn cleanup_session_dir_returns_ok_for_nonexistent_directory() {
        // arrange — 디렉토리 부재.
        let tmp = TempDir::new().expect("tmpdir");
        let dir = tmp.path().join("fug-nonexistent");
        assert!(!dir.exists());

        // act + assert — idempotent (NotFound silent).
        cleanup_session_dir(&dir).expect("ok on missing");
    }

    // ---- sweep_stale_dirs ----

    #[test]
    fn sweep_stale_dirs_removes_older_than_max_age() {
        // arrange — fug-* 디렉토리 1개 + mtime 을 *aged* 시점으로 조정.
        let tmp = TempDir::new().expect("tmpdir");
        let stale = tmp.path().join("fug-stale");
        std::fs::create_dir_all(&stale).expect("create");
        // mtime 을 *1년 전* 으로 직접 set — std::fs::File 의 set_modified.
        let one_year = Duration::from_secs(365 * 24 * 3600);
        let aged = SystemTime::now() - one_year;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .or_else(|_| std::fs::File::open(&stale))
            .expect("open dir");
        let _ = file.set_modified(aged);
        // 일부 플랫폼 (macOS) 에서는 디렉토리 mtime set 가 디렉토리 자체에 안 먹을
        // 수 있어 디렉토리 안의 *file* 의 mtime 으로 fallback 자리 — 다만 sweep 의
        // entry.metadata() 는 디렉토리 mtime 자체를 본다. macOS 의 std 는 dir mtime
        // set 지원. 만약 set_modified 실패 시 test 가 자연 skip 안 됨 — 명시 fail.
        let actual_mtime = std::fs::metadata(&stale)
            .expect("meta")
            .modified()
            .expect("mtime");
        assert!(
            actual_mtime <= SystemTime::now() - Duration::from_secs(60),
            "set_modified did not take effect — mtime: {actual_mtime:?}",
        );

        // act — max_age = 7 days.
        sweep_stale_dirs(tmp.path(), STALE_DIR_MAX_AGE);

        // assert — stale 디렉토리 삭제.
        assert!(!stale.exists(), "stale directory should be swept");
    }

    #[test]
    fn sweep_stale_dirs_preserves_fresh_directory() {
        // arrange — fresh fug-* 디렉토리.
        let tmp = TempDir::new().expect("tmpdir");
        let fresh = tmp.path().join("fug-fresh");
        std::fs::create_dir_all(&fresh).expect("create");

        // act
        sweep_stale_dirs(tmp.path(), STALE_DIR_MAX_AGE);

        // assert — fresh 디렉토리 보존.
        assert!(fresh.exists());
    }

    #[test]
    fn sweep_stale_dirs_ignores_non_fug_prefix_directories() {
        // arrange — `other-old/` 디렉토리 + aged mtime.
        let tmp = TempDir::new().expect("tmpdir");
        let other = tmp.path().join("other-old");
        std::fs::create_dir_all(&other).expect("create");
        let aged = UNIX_EPOCH + Duration::from_secs(1);
        let file = std::fs::File::open(&other).expect("open dir");
        let _ = file.set_modified(aged);

        // act — fug-* 만 sweep.
        sweep_stale_dirs(tmp.path(), STALE_DIR_MAX_AGE);

        // assert — non-fug 디렉토리 보존 (prefix 매칭 자리 격리).
        assert!(other.exists(), "non-fug directory should not be swept");
    }

    #[test]
    fn sweep_stale_dirs_silent_when_tmp_root_unreadable() {
        // arrange — 존재 부재 path → read_dir 실패.
        let nonexistent = PathBuf::from("/nonexistent/path/fug-test-sweep");

        // act + assert — panic 0 (silent 종료).
        sweep_stale_dirs(&nonexistent, STALE_DIR_MAX_AGE);
    }

    // ---- truncate_with_marker ----

    #[test]
    fn truncate_with_marker_short_content_returns_unchanged() {
        let actual = truncate_with_marker("hello", 50, 50, "spill at /tmp/x");
        assert_eq!("hello", actual);
    }

    #[test]
    fn truncate_with_marker_long_content_inserts_marker_with_path() {
        // arrange — 200B ASCII, head=50 + tail=50.
        let content = "a".repeat(200);

        // act
        let result = truncate_with_marker(&content, 50, 50, "spill at /tmp/x.log");

        // assert — marker + path 포함.
        assert!(result.contains("bytes omitted"));
        assert!(result.contains("spill at /tmp/x.log"));
        assert!(result.starts_with(&"a".repeat(50)));
        assert!(result.ends_with(&"a".repeat(50)));
    }

    // ---- sanitize_filename ----

    #[test]
    fn sanitize_filename_replaces_slash_and_dotdot() {
        // arrange + act + assert — `..` + `/` 둘 다 sanitize 자리.
        assert_eq!("foo_bar", sanitize_filename("foo/bar"));
        assert_eq!("foo_bar", sanitize_filename("foo\\bar"));
        // `../escape` — `/` 가 char map 에서 `_` → `.._escape`, 그리고 `..` 가
        // replace → `__escape` (두 단계 sanitize 둘 다 발동).
        assert_eq!("__escape", sanitize_filename("../escape"));
        // `..` 단독도 `_` 로 치환.
        assert_eq!("_", sanitize_filename(".."));
    }
}
