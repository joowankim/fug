//! `PermissionPromptBehavior` — `ChatBehavior::before_tool` slot 의 *첫 외부
//! 호출자* (η-2b 산출 표면의 첫 실 use case).
//!
//! η-2d 가 명시적으로 *"η-app 진입 시 실 UX 마찰 기반"* 으로 deferred 한 자리.
//! 본 모듈 작성 중 *실 표면 검증*: `before_tool(&ToolCallView, &HookCtx) ->
//! Option<BlockReason>` (2-state, *None 허용 / Some(UserDenied) 차단*). 기획 doc
//! § 디자인 결정 § 6 의 *추정 `BeforeToolDecision` 3-variant enum* 은 실 표면
//! 부재 — `Option<BlockReason>` + Application 측 *abort 직접 표현 부재 자리* 가
//! 실 발견.
//!
//! UI thread 와 동기화: behavior async fn 이 *사용자 결정 도달까지 await*, UI
//! 가 KeyEvent 수신 후 결정 채움. 2 `Notify` (request 알림 + decision 알림)
//! + 공유 `Arc<Mutex<PermissionState>>` 패턴.
//!
//! # FUG-67 진화 — 3-way 분기
//!
//! 기존 *2-state (auto_allow / prompt)* 가 *3-way (allow / deny / prompt) +
//! config + skill turn 정책* 으로 확장. [`PermissionPromptBehavior`] 안 `policy:
//! PermissionPolicy` field 가 config + CLI `--yolo` 의 frozen view. [`before_tool`]
//! 분기 순서:
//!
//! 1. `PermissionPolicy::AllowAll` (yolo / env / config 의 OR) → `None`
//! 2. `skill_perms` 분기 — skill turn 동안의 category 별 `Allow` / `Deny` 명시 정책
//! 3. config category 분기 — `bash` / `write` / `mcp` 매칭 → `Allow` / `Deny` / fall-through
//! 4. `allow_list` (`AllowAlways` 누적, 기존 동작) → `None`
//! 5. user prompt → 기존 흐름
//!
//! [`before_tool`]: PermissionPromptBehavior::before_tool

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{Mutex, Notify, RwLock};

use fug_loop::chat::ChatBehavior;
use fug_kernel::{HookCtx, ToolCallView};
use fug_tools::bash::BashArgs;
use fug_types::{BlockReason, NoCustom};
use serde::Deserialize;

use crate::config::AppConfig;

const ENV_AUTO_ALLOW: &str = "FUG_PERMISSION_AUTO_ALLOW";

/// config + CLI `--yolo` 의 *frozen view* — setup 1회 build 후 `PermissionPromptBehavior`
/// 가 owned 보유.
///
/// 두 variant — *AllowAll = 모든 분기 우회*, *Configured = category 별 매칭*. 두
/// 의미를 같은 struct 안 `auto_allow: bool` field 로 표현하면 *"AllowAll 시
/// 다른 field 무시"* 라는 invariant 가 *코드 외부에 의존* — enum variant 분리로
/// *코드 자체가 invariant 표현* (ground-truth § 2 *타입으로 강제* 정합).
///
/// `Configured` 의 sub-policy 는 setup 시점에 build (`from_config_and_yolo`).
/// config 의 `allow_tools` 는 본 enum 이 아닌 `PermissionState.allow_list` 에
/// 별도 prefill (기존 자리 보존).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum PermissionPolicy {
    /// `--yolo` / env `FUG_PERMISSION_AUTO_ALLOW=1` / config `[permission].auto_allow`
    /// 중 어느 하나라도 active — 모든 분기 우회 + 모든 tool 자동 허용. `before_tool`
    /// 의 step 1 즉시 `None` 반환.
    AllowAll,
    /// config 기반 category 매칭 정책 — `bash` / `write` / `mcp` sub-policy 묶음.
    /// `Box` 자리는 *variant size 차이* 회피 (clippy `large_enum_variant`) +
    /// setup 1회 heap alloc 비용 무시할 수준.
    Configured(Box<ConfiguredPolicy>),
}

/// [`PermissionPolicy::Configured`] 의 sub-state 묶음 — `bash` / `write` / `mcp`
/// 3 category 매칭 정책 한 자리.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ConfiguredPolicy {
    pub(crate) bash: BashPolicy,
    pub(crate) write: WritePolicy,
    pub(crate) mcp: McpPolicy,
}

impl ConfiguredPolicy {
    /// 외부 사용자 / test fixture 진입 — `#[non_exhaustive]` 우회 + 3 sub-policy
    /// 명시 인자.
    pub fn new(bash: BashPolicy, write: WritePolicy, mcp: McpPolicy) -> Self {
        Self { bash, write, mcp }
    }

    /// config 의 `bash` / `write` / `mcp` sub-section 으로 정책 build. chat 의
    /// `[chat.permission]` 과 task 의 `[task.permission]` 이 같은 자리를 쓴다.
    /// `write.scope` 의 각 path 는 [`canonicalize_for_match`].
    pub fn from_sections(
        bash: &crate::config::chat::BashPermission,
        write: &crate::config::chat::WritePermission,
        mcp: &crate::config::chat::McpPermission,
    ) -> Self {
        Self {
            bash: BashPolicy {
                allow: bash.allow.iter().cloned().collect(),
                deny: bash.deny.iter().cloned().collect(),
            },
            write: WritePolicy {
                scope: write.scope.iter().map(|p| canonicalize_for_match(p)).collect(),
            },
            mcp: McpPolicy {
                allow: mcp.allow.iter().cloned().collect(),
                deny: mcp.deny.iter().cloned().collect(),
            },
        }
    }

    /// tool 호출 하나를 category 정책(bash first-token / write path scope / mcp
    /// name)에 맞춰 본다. 어느 정책에도 걸리지 않으면 `None` — 그 뒤 처리는
    /// caller 몫(chat 은 allow_list·prompt, task 는 `default`).
    pub fn decide(&self, tool_name: &str, args_json: &str) -> Option<MatchDecision> {
        match classify(tool_name) {
            ToolCategory::Bash => match_bash(args_json, &self.bash),
            ToolCategory::Write => match_write(args_json, &self.write),
            ToolCategory::Mcp => match_mcp(tool_name, &self.mcp),
            ToolCategory::Other => None,
        }
    }
}

impl Default for PermissionPolicy {
    /// 기본 = 빈 sub-policy 의 `Configured` (= 모든 호출 prompt 진입, 기존 동작
    /// 보존). `--yolo` / env / config 부재 시 자연 도달.
    fn default() -> Self {
        Self::Configured(Box::default())
    }
}

/// `bash` tool 의 first-token 매칭 정책 (FUG-67 D1).
///
/// deny 우선 — 동일 token 이 양쪽 list 에 있으면 deny.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct BashPolicy {
    pub(crate) allow: HashSet<String>,
    pub(crate) deny: HashSet<String>,
}

impl BashPolicy {
    /// 외부 사용자 / test fixture 진입 — `#[non_exhaustive]` 우회.
    pub fn new(allow: HashSet<String>, deny: HashSet<String>) -> Self {
        Self { allow, deny }
    }
}

/// `write` / `edit` tool 의 path scope 정책 (FUG-67 D2).
///
/// scope 부재 (`vec![]`) → fall-through. scope 활성 + 미매치 → `Deny`. prefix
/// 는 setup 시점에 canonicalize ([`canonicalize_for_match`]).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct WritePolicy {
    pub(crate) scope: Vec<PathBuf>,
}

impl WritePolicy {
    /// 외부 사용자 / test fixture 진입 — `#[non_exhaustive]` 우회.
    pub fn new(scope: Vec<PathBuf>) -> Self {
        Self { scope }
    }
}

/// MCP (non-builtin) tool 의 name 직접 매칭 정책 (FUG-67 D8 (A)).
///
/// deny 우선. classify 결과 `ToolCategory::Mcp` 인 tool 만 본 정책 진입.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct McpPolicy {
    pub(crate) allow: HashSet<String>,
    pub(crate) deny: HashSet<String>,
}

impl McpPolicy {
    /// 외부 사용자 / test fixture 진입 — `#[non_exhaustive]` 우회.
    pub fn new(allow: HashSet<String>, deny: HashSet<String>) -> Self {
        Self { allow, deny }
    }
}

impl PermissionPolicy {
    /// 모든 tool 자동 허용 — `--yolo` 동등 + 테스트 fixture 자리. variant 이름의
    /// alias factory.
    pub fn allow_all() -> Self {
        Self::AllowAll
    }

    /// config + CLI yolo + env 를 OR 합성한 frozen view.
    ///
    /// yolo / env / config.auto_allow 중 어느 하나라도 active → [`Self::AllowAll`].
    /// 모두 false → [`Self::Configured`] (sub-policy 는 config 의 `bash` / `write` /
    /// `mcp` sub-section 으로 채움).
    ///
    /// `write.scope` 의 각 path 는 setup 시점에 [`canonicalize_for_match`] —
    /// symlink 해소 + cwd-relative absolute. canonicalize 실패 시 cwd join
    /// fallback.
    pub fn from_config_and_yolo(config: &AppConfig, yolo: bool) -> Self {
        if yolo || env_auto_allow() || config.permission.auto_allow {
            return Self::AllowAll;
        }
        Self::Configured(Box::new(ConfiguredPolicy::from_sections(
            &config.permission.bash,
            &config.permission.write,
            &config.permission.mcp,
        )))
    }
}

/// skill 활성화 동안의 *권한 정책 활성/비활성* 핸들.
///
/// `SkillPolicyHandle` 패턴 정합 — `Arc<RwLock<Option<_>>>` 공유 state.
/// `PermissionPromptBehavior` 가 *behavior 측 state* 보유, RunLoop 가 *handle*
/// 보유. RunLoop 가 skill dispatch 직후 `activate(perms)`. *후속 plain user
/// input 입력 시 정책 유지* — 다른 `/skill:` *진입 시* 새 frontmatter (Some
/// → 교체, None → `deactivate`) 적용, session 종료 시 handle drop (FUG-92).
#[derive(Clone)]
pub struct SkillPermissionHandle {
    active: Arc<RwLock<Option<SkillPermissions>>>,
}

impl SkillPermissionHandle {
    /// `(behavior_state, handle)` 쌍 생성 — `SkillPolicyBehavior::new` 패턴 정합.
    /// `behavior_state` 는 `PermissionPromptBehavior::new` 의 5번째 인자, `handle`
    /// 은 RunLoop 가 보유.
    #[must_use]
    pub fn new() -> (Arc<RwLock<Option<SkillPermissions>>>, Self) {
        let active = Arc::new(RwLock::new(None));
        (active.clone(), Self { active })
    }

    /// skill turn 진입 — category 별 정책 활성화. 후속 `before_tool` 호출 시
    /// 본 set 의 `Allow` / `Deny` 가 step 2 자리에서 즉시 분기.
    pub async fn activate(&self, perms: SkillPermissions) {
        let mut guard = self.active.write().await;
        *guard = Some(perms);
    }

    /// skill 종료 시 — 정책 비활성화 (config 정책만 적용 복원). RunLoop 가
    /// 다른 `/skill:` *진입 시* *새 frontmatter `permissions:` 부재* 면
    /// `apply_skill_permissions_decision (None)` 분기 *자동* 호출 (FUG-92).
    pub async fn deactivate(&self) {
        let mut guard = self.active.write().await;
        *guard = None;
    }
}

/// skill `permissions:` field 의 typed view (FUG-67 D3).
///
/// inline form (`permissions: bash=deny, write=allow`) parse 결과. category 별
/// `Allow` / `Deny` 만 — *path scope value* / *list value* 는 Future Work (L3).
///
/// `entries` key = category (예: `"bash"` / `"write"` / `"mcp"`). value =
/// [`SkillPermissionRule`]. unknown category 는 entries 에 *그대로 진입* 자연 —
/// `PermissionPromptBehavior` 의 [`classify`] 가 분기 자리에서 무영향 처리
/// (forward-compat). 활성 자리 = `SkillPermissionHandle`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkillPermissions {
    pub(crate) entries: HashMap<String, SkillPermissionRule>,
}

impl SkillPermissions {
    /// 외부 사용자 / test fixture 자리 — `#[non_exhaustive]` 우회 + 명시 의도.
    pub fn new(entries: HashMap<String, SkillPermissionRule>) -> Self {
        Self { entries }
    }
}

/// skill turn 동안의 *category 별 정책* (FUG-67 D3 — `allow` / `deny` 2 자리).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkillPermissionRule {
    /// 해당 category 의 tool 호출 — prompt 0 + config / allow_list 우회.
    Allow,
    /// 해당 category 의 tool 호출 — `UserDenied` 즉시 차단 + prompt 0.
    Deny,
}

/// config 분기의 매칭 결과 — `Allow` / `Deny` 두 자리. `None` 반환 = 분기 부재
/// (fall-through to step 4 — allow_list 또는 prompt).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchDecision {
    /// 정책이 허용.
    Allow,
    /// 정책이 거부.
    Deny,
}

/// tool name 으로 category 분류 (FUG-67 M4). non-builtin (= 4 default 외) 은
/// 모두 `Mcp` — FUG-65 산출 정합 (`read` 는 *side-effect 0* 자리라 `Other` 로
/// fall-through, L7 자리).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolCategory {
    Bash,
    Write,
    Mcp,
    Other,
}

fn classify(tool_name: &str) -> ToolCategory {
    match tool_name {
        fug_tools::bash::NAME => ToolCategory::Bash,
        fug_tools::write::NAME | fug_tools::edit::NAME => ToolCategory::Write,
        fug_tools::read::NAME => ToolCategory::Other,
        _ => ToolCategory::Mcp,
    }
}

/// skill `permissions:` entries key 의 안정 직렬화 — `Other` 는 skill perms 분기
/// 부재 자리라 `None`.
fn category_key(category: ToolCategory) -> Option<&'static str> {
    match category {
        ToolCategory::Bash => Some("bash"),
        ToolCategory::Write => Some("write"),
        ToolCategory::Mcp => Some("mcp"),
        ToolCategory::Other => None,
    }
}

/// `bash` 의 first-token 매칭 — `command` 인자의 첫 whitespace 토큰을 deny/allow
/// list 와 비교. fug-tools 의 [`BashArgs`] 로 typed deserialize 라 wire schema
/// 변경 (예: `command` 필드 rename) 시 자연 컴파일 에러.
///
/// JSON parse 실패 / 빈 토큰 시 `None` (fall-through, prompt 진입).
fn match_bash(args_json: &str, policy: &BashPolicy) -> Option<MatchDecision> {
    let parsed: BashArgs = serde_json::from_str(args_json).ok()?;
    let first = parsed.command.split_whitespace().next()?;
    match_allow_deny(first, &policy.allow, &policy.deny)
}

/// `write` / `edit` 의 path scope 매칭 — `path` 인자를 [`canonicalize_for_match`]
/// 후 `scope` 의 각 prefix 와 `starts_with` 비교.
///
/// scope 부재 (`vec![]`) → `None`. scope 활성 + 1개라도 prefix 매치 시 `Allow`,
/// 미매치 시 `Deny` (의도적 보호선). write / edit 두 schema 모두 `path` 만
/// 필요해 [`PathOnlyArg`] minimal struct 가 두 자리 공통.
fn match_write(args_json: &str, policy: &WritePolicy) -> Option<MatchDecision> {
    if policy.scope.is_empty() {
        return None;
    }
    let parsed: PathOnlyArg = serde_json::from_str(args_json).ok()?;
    let canonical = canonicalize_for_match(&parsed.path);
    for prefix in &policy.scope {
        if canonical.starts_with(prefix) {
            return Some(MatchDecision::Allow);
        }
    }
    Some(MatchDecision::Deny)
}

/// MCP (non-builtin) tool 의 name 직접 매칭 — deny 우선.
fn match_mcp(tool_name: &str, policy: &McpPolicy) -> Option<MatchDecision> {
    match_allow_deny(tool_name, &policy.allow, &policy.deny)
}

/// allow/deny 두 set 의 *deny 우선 → allow* 매칭 — `match_bash` (first-token) /
/// `match_mcp` (tool name) 의 공통 분기. 두 set 모두 비매치 시 `None`.
fn match_allow_deny(
    key: &str,
    allow: &HashSet<String>,
    deny: &HashSet<String>,
) -> Option<MatchDecision> {
    if deny.contains(key) {
        return Some(MatchDecision::Deny);
    }
    if allow.contains(key) {
        return Some(MatchDecision::Allow);
    }
    None
}

/// `write` / `edit` 의 path arg 만 필요 — 두 schema 의 공통 자리. minimal
/// Deserialize 로 *full Value tree* 할당 회피.
#[derive(Deserialize)]
struct PathOnlyArg {
    path: PathBuf,
}

/// path canonicalize — file 존재 시 `fs::canonicalize` (symlink 해소), 부재 시
/// parent canonicalize + filename 합성 (write 의 새 파일 자리), parent 도 부재 시
/// cwd-relative absolute. cwd 도 실패 시 원본 path.
fn canonicalize_for_match(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if let (Some(parent), Some(filename)) = (path.parent(), path.file_name()) {
        if let Ok(parent_canonical) = std::fs::canonicalize(parent) {
            return parent_canonical.join(filename);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        return cwd.join(path);
    }
    path.to_path_buf()
}

fn env_auto_allow() -> bool {
    std::env::var(ENV_AUTO_ALLOW)
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// `before_tool` slot 의 interactive permission gate.
///
/// 책임 3축 (기획 § 디자인 결정 § 6):
/// - **WHY**: agent 의 부수효과 tool 호출 직전 사용자 confirmation.
/// - **WHAT**: `ChatBehavior::before_tool` slot impl — kernel C3 (before_hook)
///   자리에서 await.
/// - **누구**: fug (Application). policy (allow-list 누적, prompt UX)
///   는 본 모듈 책임. fug 는 slot 만 제공.
pub struct PermissionPromptBehavior {
    channel: PromptChannel,
    policy: PermissionPolicy,
    /// `SkillPermissionHandle` 가 보유한 *동일 Arc*. skill turn 동안 activate /
    /// deactivate. `None` 이면 step 2 분기 부재 = fall-through to config 분기.
    skill_perms: Arc<RwLock<Option<SkillPermissions>>>,
}

/// `PermissionPromptBehavior` 와 UI 가 *공유* 하는 prompt 채널 — 3 Arc 묶음.
/// behavior 가 `request` 로 UI 에 알림, UI 가 `state.pending` 채운 뒤 `decision`
/// 알림. setup 1회 `new()` + caller 들이 `clone()` 으로 두 쪽 진입.
#[derive(Clone)]
pub struct PromptChannel {
    /// 공유 `PermissionState` — pending 슬롯 + allow_list.
    pub state: Arc<Mutex<PermissionState>>,
    /// behavior → UI 알림: 새 prompt 표시 요청.
    pub request: Arc<Notify>,
    /// UI → behavior 알림: 결정 도달.
    pub decision: Arc<Notify>,
}

impl PromptChannel {
    /// 3 Arc 모두 초기화 — setup 1회. caller 가 본 channel 을 *clone* 해
    /// behavior 와 UI 측에 분배.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(PermissionState::default())),
            request: Arc::new(Notify::new()),
            decision: Arc::new(Notify::new()),
        }
    }
}

impl Default for PromptChannel {
    fn default() -> Self {
        Self::new()
    }
}

/// 공유 permission 상태 — UI 와 behavior 가 같은 `Arc<Mutex<...>>` 공유.
#[derive(Default)]
pub struct PermissionState {
    /// 사용자 결정 대기 중인 요청. `None` = 대기 없음.
    pub pending: Option<PendingRequest>,
    /// `AllowAlways` 누적 — 이 tool 의 다음 호출은 prompt skip.
    pub allow_list: HashSet<String>,
}

/// pending 요청의 typed view — UI 가 화면에 표시할 정보 + 결정 슬롯.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRequest {
    /// 호출 대상 tool 이름.
    pub tool_name: String,
    /// LLM 이 emit 한 schema-검증 후 args JSON (raw, UI 가 필요 시 truncate).
    pub args_preview: String,
    /// UI 가 결정 도달 시 채움. behavior 가 take 후 reset.
    pub decision: Option<PermissionDecision>,
}

/// 사용자 결정 — UI 측 KeyEvent (y/n/a) 가 만드는 값.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PermissionDecision {
    /// `y` — 1회 허용, allow_list 변경 0.
    AllowOnce,
    /// `a` — 항상 허용, allow_list 에 tool_name 추가.
    AllowAlways,
    /// `n` — 차단, `Some(BlockReason::UserDenied)` 반환.
    Deny,
}

impl PermissionPromptBehavior {
    /// 새 behavior. `channel` 은 UI 측과 공유 (caller 가 clone 후 분배). `policy`
    /// 는 setup 1회 build 후 owned. `skill_perms` 는 `SkillPermissionHandle::new`
    /// 의 첫 element — RunLoop 의 handle 과 *동일 Arc*.
    pub fn new(
        channel: PromptChannel,
        policy: PermissionPolicy,
        skill_perms: Arc<RwLock<Option<SkillPermissions>>>,
    ) -> Self {
        Self {
            channel,
            policy,
            skill_perms,
        }
    }
}

#[async_trait]
impl ChatBehavior<NoCustom> for PermissionPromptBehavior {
    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        if matches!(self.policy, PermissionPolicy::AllowAll) {
            return None;
        }
        let tool_name = call.tool_name;
        let category = classify(tool_name);
        if let Some(rule) = self.match_skill_perms(category).await {
            return match rule {
                SkillPermissionRule::Allow => None,
                SkillPermissionRule::Deny => Some(BlockReason::UserDenied),
            };
        }
        if let Some(decision) = self.match_config(tool_name, call.args_json) {
            return match decision {
                MatchDecision::Allow => None,
                MatchDecision::Deny => Some(BlockReason::UserDenied),
            };
        }
        if self.is_allow_listed(tool_name).await {
            return None;
        }
        let tool_name = tool_name.to_string();
        self.prompt(PendingRequest {
            tool_name: tool_name.clone(),
            args_preview: call.args_json.to_string(),
            decision: None,
        })
        .await;
        self.await_decision(tool_name, ctx).await
    }
}

impl PermissionPromptBehavior {
    /// skill turn 동안의 *category 별 명시 정책* 매칭. `skill_perms` 가 `None` 또는
    /// `Other` category 또는 미등록 category → `None` (fall-through).
    async fn match_skill_perms(&self, category: ToolCategory) -> Option<SkillPermissionRule> {
        let guard = self.skill_perms.read().await;
        let perms = guard.as_ref()?;
        let key = category_key(category)?;
        perms.entries.get(key).copied()
    }

    /// config category 분기 — `Configured` variant 의 sub-policy 로 매칭. `AllowAll`
    /// variant 는 step 1 에서 처리되어 도달 부재 — 방어적 `None` 반환.
    fn match_config(&self, tool_name: &str, args_json: &str) -> Option<MatchDecision> {
        let PermissionPolicy::Configured(cfg) = &self.policy else {
            return None;
        };
        cfg.decide(tool_name, args_json)
    }

    /// allow_list 에 등록된 tool 인지 — `true` 면 prompt 없이 허용.
    async fn is_allow_listed(&self, tool_name: &str) -> bool {
        self.channel.state.lock().await.allow_list.contains(tool_name)
    }

    /// pending 슬롯 설정 + UI 측에 prompt 표시 요청 신호.
    async fn prompt(&self, request: PendingRequest) {
        self.channel.state.lock().await.pending = Some(request);
        self.channel.request.notify_one();
    }

    /// UI 결정 또는 cancel 도달까지 대기. `Notify::notified()` 는 *prior
    /// notify_one* 1회 보존 — UI 가 lock 후 decision 채운 뒤 notify 시 본 await
    /// 가 즉시 resolve (race-free).
    async fn await_decision(
        &self,
        tool_name: String,
        ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        loop {
            tokio::select! {
                () = self.channel.decision.notified() => {
                    if let Some(decision) = self.consume_decision().await {
                        return self.finalize(decision, tool_name).await;
                    }
                    // spurious wakeup 또는 decision 미도달 — 다시 loop.
                }
                () = ctx.cancel.cancelled() => {
                    // cancel 시 — pending clear + Deny 반환. kernel 의 cancel
                    // branch 가 *상위 stage* 우선 진행이라 *반환값 semantic
                    // mismatch 무영향*. 명시 deny 가 자가 설명.
                    self.clear_pending().await;
                    return Some(BlockReason::UserDenied);
                }
            }
        }
    }

    /// pending.decision 을 *take* + pending 슬롯 reset. `None` = 미도달.
    async fn consume_decision(&self) -> Option<PermissionDecision> {
        let mut state = self.channel.state.lock().await;
        let decision = state.pending.as_mut().and_then(|p| p.decision.take());
        if decision.is_some() {
            state.pending = None;
        }
        decision
    }

    /// 결정값 → `Option<BlockReason>` 변환. `AllowAlways` 면 allow_list 누적.
    async fn finalize(
        &self,
        decision: PermissionDecision,
        tool_name: String,
    ) -> Option<BlockReason> {
        match decision {
            PermissionDecision::AllowOnce => None,
            PermissionDecision::AllowAlways => {
                self.channel.state.lock().await.allow_list.insert(tool_name);
                None
            }
            PermissionDecision::Deny => Some(BlockReason::UserDenied),
        }
    }

    /// pending 슬롯 reset — cancel 경로.
    async fn clear_pending(&self) {
        self.channel.state.lock().await.pending = None;
    }
}

#[cfg(test)]
mod tests;
