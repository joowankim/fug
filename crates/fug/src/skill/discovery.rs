//! skill discovery — `discover_skills` + `discover_skills_from_roots` + 내부
//! helper `scan_root` / `load_cli_skill` / `insert_parsed` (FUG-75 분리).
//!
//! 3 source 통합 (CLI / project / global) + [`SkillSource`] 할당 + parse 실패
//! warning collect. *우선순위 CLI > project > global* (`HashMap::insert` 의 마지막
//! 호출 override 정합).
//!
//! [`SkillSource`]: super::SkillSource

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::parse::parse_skill_md;
use super::{ParsedSkill, Skill, SkillIndex, SkillSource};

/// project / global root 의 sub-directory — 두 곳 모두 동일 자리
/// (`<root>/.agents/skills/<name>/SKILL.md`).
const SKILLS_SUBDIR: &str = ".agents/skills";

/// env 기반 auto-detect discovery — `dirs::home_dir()` + `std::env::current_dir()`
/// 으로 root 해소 후 [`discover_skills_from_roots`] 위임.
///
/// `no_skills = true` 시 빈 [`SkillIndex`] 즉시 반환 (E4 — 격리 환경 자리).
pub fn discover_skills(cli_paths: &[PathBuf], no_skills: bool) -> SkillIndex {
    if no_skills {
        return SkillIndex::default();
    }
    let global = dirs::home_dir().map(|h| h.join(SKILLS_SUBDIR));
    let project = std::env::current_dir().ok().map(|c| c.join(SKILLS_SUBDIR));
    discover_skills_from_roots(project.as_deref(), global.as_deref(), cli_paths)
}

/// 명시 root 기반 discovery — 통합 test 진입점.
///
/// 순서:
/// 1. `global_root` scan (있으면) — `SkillSource::Global`.
/// 2. `project_root` scan (있으면) — `SkillSource::Project` (global override).
/// 3. `cli_paths` 의 각 path 진입 — `SkillSource::Cli` (둘 다 override).
///
/// 부재 root 는 silent (warning 0). parse 실패 / SKILL.md 부재는 warning
/// collect, entries 진입 0.
pub fn discover_skills_from_roots(
    project_root: Option<&Path>,
    global_root: Option<&Path>,
    cli_paths: &[PathBuf],
) -> SkillIndex {
    let mut entries: HashMap<String, Skill> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();

    if let Some(root) = global_root {
        scan_root(root, SkillSource::Global, &mut entries, &mut warnings);
    }
    if let Some(root) = project_root {
        scan_root(root, SkillSource::Project, &mut entries, &mut warnings);
    }
    for path in cli_paths {
        load_cli_skill(path, &mut entries, &mut warnings);
    }

    SkillIndex { entries, warnings }
}

fn scan_root(
    root: &Path,
    source: SkillSource,
    entries: &mut HashMap<String, Skill>,
    warnings: &mut Vec<String>,
) {
    let Ok(dir) = std::fs::read_dir(root) else {
        return; // 부재 silent.
    };
    for entry in dir.flatten() {
        let entry_path = entry.path();
        if !entry_path.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        let skill_md = entry_path.join("SKILL.md");
        if !skill_md.exists() {
            warnings.push(format!("skill '{dir_name}' SKILL.md not found"));
            continue;
        }
        match parse_skill_md(&skill_md) {
            Ok(parsed) => insert_parsed(entries, parsed, source),
            Err(e) => warnings.push(format!("skill '{dir_name}' parse failed: {e}")),
        }
    }
}

fn load_cli_skill(
    path: &Path,
    entries: &mut HashMap<String, Skill>,
    warnings: &mut Vec<String>,
) {
    match parse_skill_md(path) {
        Ok(parsed) => insert_parsed(entries, parsed, SkillSource::Cli),
        Err(e) => {
            let label = path.display();
            warnings.push(format!("--skill {label}: parse failed: {e}"));
        }
    }
}

/// `ParsedSkill` + `SkillSource` 조합 → `entries` 진입. `scan_root` + `load_cli_skill`
/// 의 공통 자리 (`Skill { name, description, body, source }` 조립 + `entries.insert`).
fn insert_parsed(
    entries: &mut HashMap<String, Skill>,
    parsed: ParsedSkill,
    source: SkillSource,
) {
    let ParsedSkill {
        name,
        description,
        body,
        tools,
        permissions,
        output_limits,
    } = parsed;
    entries.insert(
        name.clone(),
        Skill {
            name,
            description,
            body,
            source,
            tools,
            permissions,
            output_limits,
        },
    );
}
