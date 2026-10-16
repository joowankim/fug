//! Application-local skill 시스템 — agentskills.io canonical spec 의 *M1
//! minimal viable* 구현 (FUG-54).
//!
//! **scope = instructions only** — `/skill:<name> [args]` 호출 시 SKILL.md 의
//! body 를 그 turn 의 user message 자리에 합성해 LLM 에 전달. *tool 0 / behavior
//! 0 / progressive disclosure 0* (M2/M3 자리). system_prompt 영향 0.
//!
//! 자리 분리 (FUG-75 — 4 sub-module 진입):
//! - **[`parse`]** — SKILL.md frontmatter parser 자리 (`parse_skill_md` +
//!   `parse_minimal_yaml` + 3 inline value parser + byte size parser). *source
//!   모름* 순수 함수. *얕은 책임* (§ 3).
//! - **[`discovery`]** — 3 source 통합 ([`discover_skills`] /
//!   [`discover_skills_from_roots`]) + `SkillSource` 할당 + parse 실패
//!   warning collect. *우선순위 CLI > project > global*.
//! - **[`dispatch`]** — 순수 분기 함수 ([`compose_body`] +
//!   [`dispatch_skill_compose`] + [`DispatchOutcome`]). `RunLoop` 의 실
//!   `IdleChat` / `ActiveChat` 의존을 *helper 추출* 으로 우회 → 단위 검증 가능.
//! - **mod.rs (본 파일)** — 4 sub-module 의 *공유 데이터 타입* ([`Skill`] /
//!   [`SkillSource`] / [`SkillIndex`] / [`SkillParseError`] / [`ParsedSkill`] /
//!   [`FrontmatterFields`]) + `pub use` re-export (외부 API 무손).
//!
//! Discovery 위치 (M1 결정):
//! - **CLI** — `--skill <PATH>` (repeatable). path 는 `<name>/SKILL.md` 직접
//!   경로. 우선순위 최강.
//! - **project** — cwd `.agents/skills/<name>/SKILL.md`. ancestor scan 부재.
//! - **global** — `~/.agents/skills/<name>/SKILL.md`. 가장 약함.
//!
//! Invariant (디렉토리 명 = frontmatter `name` 3중 일치, case-sensitive) 는
//! [`parse_skill_md`] 가 [`SkillParseError::NameMismatch`] 로 강제. *얕은
//! enforcement* (§ 2 — *runtime check 충분*, parse 1 자리 단일).

use std::collections::HashMap;

use thiserror::Error;

use crate::app::chat::skill_output_limits::OutputLimits;
use crate::permission::SkillPermissions;

pub mod discovery;
pub mod dispatch;
pub mod parse;

// 외부 API 무손 — FUG-75 분리 전 `fug::skill::<item>` 진입점 그대로 보존.
pub use discovery::{discover_skills, discover_skills_from_roots};
pub use dispatch::{compose_body, dispatch_skill_compose, DispatchOutcome};
pub use parse::{parse_minimal_yaml, parse_skill_md};

/// 한 skill 의 in-memory 표현 — SKILL.md 의 frontmatter + body + 발견 source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// 디렉토리 명 = frontmatter `name` (parse 시점 동일성 강제). 호출 자리
    /// `/skill:<name>` 의 `<name>` 매치 key.
    pub name: String,
    /// frontmatter `description:` 값. 부재 시 `None` (M1 에서는 사용 자리 0 —
    /// 후속 progressive disclosure 자리 진입 시 system_prompt 합류).
    pub description: Option<String>,
    /// frontmatter delimiter 뒤 markdown body. 호출 시 user message 자리.
    pub body: String,
    /// 발견 source — 같은 `name` 이 여러 source 에 있을 때 우선순위 표현.
    pub source: SkillSource,
    /// frontmatter `tools:` 값 — skill turn 동안 *허용 tool name set* (FUG-63 D3).
    ///
    /// - `None` — `tools:` 키 부재 = *default 모든 tool 허용* (기존 동작 보존)
    /// - `Some(vec)` — `tools: [read, edit]` 형식 = *그 list 의 tool name 만 허용*
    /// - `Some(vec![])` — `tools: []` = *모든 tool 차단 강한 격리*
    ///
    /// 적용 지점 = `SkillPolicyBehavior::activate(set)` 호출 — RunLoop 가 skill
    /// dispatch 직후 set. *후속 plain user input 입력 시 정책 유지* — 다른
    /// `/skill:` *진입 시* *새 frontmatter* 가 적용 (FUG-92).
    pub tools: Option<Vec<String>>,
    /// frontmatter `permissions:` 값 (FUG-67 D3) — skill turn 동안의 *category 별
    /// 정책*. `None` = 키 부재 (config 정책만 적용). `Some(map)` = inline form 의
    /// parse 결과 (`bash=allow` / `write=deny` 류). 적용 자리는 FUG-67 commit 4
    /// 의 `SkillPermissionHandle::activate` (본 commit 부재).
    pub permissions: Option<SkillPermissions>,
    /// frontmatter `output_limits:` 값 (FUG-64 D2) — skill turn 동안의 *tool 결과
    /// size cap*. `None` = 키 부재 (cap 미명시 자리, passthrough). `Some(limits)` =
    /// inline form 의 parse 결과 (`default=50KB, bash=200KB` 류). 적용 자리는
    /// FUG-64 commit 3 의 `SkillOutputLimitsHandle::activate` (본 commit 부재).
    pub output_limits: Option<OutputLimits>,
}

/// skill 발견 source — variant 순서 = *의미적 우선순위* (`Cli` 최강 → `Global`
/// 가장 약함). *실 insert 순서* 는 역순 (`discover_skills_from_roots` 안 Global
/// → Project → Cli) — `HashMap::insert` 의 *마지막 호출 override* 정합.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    /// `--skill <PATH>` flag 진입 — 사용자 명시, 최우선.
    Cli,
    /// cwd `.agents/skills/<name>/` — 프로젝트 자기 자리.
    Project,
    /// `~/.agents/skills/<name>/` — 사용자 home 의 공유 자리.
    Global,
}

/// discovery 결과 — 사용 가능 skill 의 cache + startup warning 모음.
///
/// `entries` 의 key = `Skill.name` (동일성 보장). `warnings` 는 parse 실패 /
/// SKILL.md 부재 자리 — stderr 1회 출력 자리 (`App::run` 의 TUI raw mode 진입
/// *전* 자리).
#[derive(Debug, Default)]
pub struct SkillIndex {
    /// `name → Skill` 매핑. 우선순위 override 결과.
    pub entries: HashMap<String, Skill>,
    /// startup warning — TUI 진입 전 stderr 출력 자리.
    pub warnings: Vec<String>,
}

/// [`parse_skill_md`] 의 실패 자리.
#[derive(Debug, Error)]
pub enum SkillParseError {
    /// 파일이 `---\n` 으로 시작 안 함 또는 닫는 `\n---\n` 부재.
    #[error("frontmatter missing or malformed (expected `---\\n...\\n---\\n` delimiter)")]
    MissingFrontmatter,
    /// frontmatter 안 `name:` 키 부재.
    #[error("frontmatter missing required `name:` key")]
    MissingName,
    /// 디렉토리 명 ≠ frontmatter `name`.
    #[error("name mismatch: directory `{dir}` vs frontmatter `{frontmatter}`")]
    NameMismatch {
        /// 디렉토리 명 (path 의 parent file_name).
        dir: String,
        /// frontmatter `name:` value.
        frontmatter: String,
    },
    /// `std::fs::read_to_string` 실패.
    #[error("read SKILL.md failed: {0}")]
    Io(#[from] std::io::Error),
}

/// [`parse_skill_md`] 의 *source-agnostic* 반환 — caller (discovery) 가 +
/// [`SkillSource`] 조합해 [`Skill`] 조립. 명명된 field 자리 — tuple 위치 swap
/// 실수 차단.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkill {
    pub name: String,
    pub description: Option<String>,
    pub body: String,
    /// frontmatter `tools:` 값 (FUG-63). `Skill::tools` 와 동일 의미 — 자세히는
    /// [`Skill::tools`] 참조.
    pub tools: Option<Vec<String>>,
    /// frontmatter `permissions:` 값 (FUG-67). `Skill::permissions` 와 동일 의미.
    pub permissions: Option<SkillPermissions>,
    /// frontmatter `output_limits:` 값 (FUG-64). `Skill::output_limits` 와 동일 의미.
    pub output_limits: Option<OutputLimits>,
}

/// [`parse_minimal_yaml`] 반환 — frontmatter 의 인식 키 5종 (body 부재). caller
/// ([`parse_skill_md`]) 가 body 합쳐 [`ParsedSkill`] 조립. tuple `(String,
/// Option<String>, Option<Vec<String>>, ...)` 의 *type_complexity clippy 회피* +
/// 명명 field 자리 swap 실수 차단.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterFields {
    pub name: String,
    pub description: Option<String>,
    pub tools: Option<Vec<String>>,
    /// `permissions:` 키 (FUG-67). 부재 시 `None`, 존재 시 parse 결과
    /// (`parse::parse_permissions_inline`).
    pub permissions: Option<SkillPermissions>,
    /// `output_limits:` 키 (FUG-64). 부재 시 `None`, 존재 시 parse 결과
    /// (`parse::parse_output_limits_inline`).
    pub output_limits: Option<OutputLimits>,
}
