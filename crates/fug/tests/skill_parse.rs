//! `skill::parse_skill_md` / `skill::discover_skills_from_roots` 의 통합 테스트
//! — fixture (`tests/skills/<name>/SKILL.md`) + tmpdir 기반 (FUG-54).
//!
//! 단위 함수 (`parse_minimal_yaml` / `compose_body` / `dispatch_skill_compose`)
//! 는 `src/skill.rs` 안 `#[cfg(test)] mod tests` 자리.

use std::path::{Path, PathBuf};

use fug::skill::{
    Skill, SkillParseError, SkillSource, discover_skills_from_roots, parse_skill_md,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/skills")
        .join(name)
        .join("SKILL.md")
}

#[test]
fn parse_valid_skill_returns_parsed_skill_with_named_fields() {
    // arrange
    let path = fixture("valid-skill");

    // act
    let actual = parse_skill_md(&path).expect("valid fixture parses");

    // assert — A5: ParsedSkill 의 명명 field.
    assert_eq!("valid-skill", actual.name);
    assert_eq!(Some("hello"), actual.description.as_deref());
    assert_eq!("body text", actual.body);
}

#[test]
fn parse_no_frontmatter_returns_missing_frontmatter() {
    // arrange — frontmatter delimiter 부재 fixture.
    let path = fixture("no-frontmatter");

    // act
    let result = parse_skill_md(&path);

    // assert — A6.
    assert!(matches!(result, Err(SkillParseError::MissingFrontmatter)));
}

#[test]
fn parse_name_mismatch_returns_name_mismatch_with_both_names() {
    // arrange — 디렉토리 명 = "name-mismatch", frontmatter name = "other".
    let path = fixture("name-mismatch");

    // act
    let result = parse_skill_md(&path);

    // assert — A7: 두 명 모두 표현.
    match result {
        Err(SkillParseError::NameMismatch { dir, frontmatter }) => {
            assert_eq!("name-mismatch", dir);
            assert_eq!("other", frontmatter);
        }
        other => panic!("expected NameMismatch, got {other:?}"),
    }
}

#[test]
fn parse_missing_name_returns_missing_name() {
    // arrange — frontmatter 안 description 만 있고 name 키 부재.
    let path = fixture("missing-name");

    // act
    let result = parse_skill_md(&path);

    // assert — A8.
    assert!(matches!(result, Err(SkillParseError::MissingName)));
}

/// tmpdir 안 `<root>/<name>/SKILL.md` fixture 작성 helper. 우선순위 / warning
/// test 가 격리된 디스크 상태에서 동작.
fn write_skill(root: &Path, name: &str, frontmatter_name: &str, body: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("mkdir tmp skill dir");
    let content = format!("---\nname: {frontmatter_name}\n---\n{body}\n");
    std::fs::write(dir.join("SKILL.md"), content).expect("write SKILL.md");
}

#[test]
fn discover_skills_priority_cli_overrides_project_overrides_global() {
    // arrange — 같은 name "foo" 가 3 source 모두 존재 + body 가 source 별 다름.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let global = tmp.path().join("global");
    let project = tmp.path().join("project");
    let cli_root = tmp.path().join("cli");
    write_skill(&global, "foo", "foo", "from-global");
    write_skill(&project, "foo", "foo", "from-project");
    write_skill(&cli_root, "foo", "foo", "from-cli");
    let cli_paths = vec![cli_root.join("foo").join("SKILL.md")];

    // act
    let index = discover_skills_from_roots(Some(&project), Some(&global), &cli_paths);

    // assert — A15: Cli 가 최우선, body + source 확인.
    let skill: &Skill = index.entries.get("foo").expect("foo present");
    assert_eq!("from-cli", skill.body);
    assert_eq!(SkillSource::Cli, skill.source);
    assert!(
        index.warnings.is_empty(),
        "no warnings expected, got {:?}",
        index.warnings
    );
}

#[test]
fn discover_skills_project_overrides_global_when_no_cli() {
    // arrange — CLI 부재, project + global 만.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let global = tmp.path().join("global");
    let project = tmp.path().join("project");
    write_skill(&global, "foo", "foo", "from-global");
    write_skill(&project, "foo", "foo", "from-project");

    // act
    let index = discover_skills_from_roots(Some(&project), Some(&global), &[]);

    // assert — project 가 global 위.
    let skill = index.entries.get("foo").expect("foo present");
    assert_eq!("from-project", skill.body);
    assert_eq!(SkillSource::Project, skill.source);
}

#[test]
fn discover_skills_parse_failure_collects_warning_and_skips_entry() {
    // arrange — name-mismatch fixture 디렉토리 작성.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let project = tmp.path().join("project");
    write_skill(&project, "good", "good", "ok body");
    write_skill(&project, "bad-name", "wrong", "body"); // 디렉토리 명 != frontmatter name

    // act
    let index = discover_skills_from_roots(Some(&project), None, &[]);

    // assert — A17: good 만 entries 진입, bad 는 warnings 1줄.
    assert!(index.entries.contains_key("good"));
    assert!(!index.entries.contains_key("bad-name"));
    assert!(!index.entries.contains_key("wrong"));
    assert_eq!(1, index.warnings.len(), "expected 1 warning, got {:?}", index.warnings);
    assert!(index.warnings[0].contains("bad-name"), "warning mentions dir name");
}

#[test]
fn discover_skills_missing_skill_md_emits_warning() {
    // arrange — 디렉토리만 있고 SKILL.md 부재.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("empty-skill")).expect("mkdir");

    // act
    let index = discover_skills_from_roots(Some(&project), None, &[]);

    // assert — warning 1줄, entries 0.
    assert!(index.entries.is_empty());
    assert_eq!(1, index.warnings.len());
    assert!(index.warnings[0].contains("empty-skill"));
}

#[test]
fn discover_skills_absent_roots_silent() {
    // arrange — 모든 root 부재.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let missing = tmp.path().join("does-not-exist");

    // act
    let index = discover_skills_from_roots(Some(&missing), Some(&missing), &[]);

    // assert — silent (warning 0, entries 0).
    assert!(index.entries.is_empty());
    assert!(
        index.warnings.is_empty(),
        "absent roots should be silent, got {:?}",
        index.warnings
    );
}

#[test]
fn discover_skills_cli_path_invalid_collects_warning() {
    // arrange — `--skill <PATH>` 의 path 가 부재 (디스크에 없음).
    let tmp = tempfile::tempdir().expect("tmpdir");
    let nonexistent = tmp.path().join("missing").join("SKILL.md");
    let cli_paths = vec![nonexistent.clone()];

    // act
    let index = discover_skills_from_roots(None, None, &cli_paths);

    // assert — io 실패 → warning collect, entries 진입 0.
    assert!(index.entries.is_empty());
    assert_eq!(1, index.warnings.len());
    let warning = &index.warnings[0];
    assert!(
        warning.contains("--skill") && warning.contains("parse failed"),
        "warning should mention --skill prefix and parse failure, got: {warning}"
    );
}

#[test]
fn discover_skills_non_directory_entries_silently_skipped() {
    // arrange — `<root>/<name>` 자리에 *디렉토리 아닌 파일* 두면 silent skip
    // (warning 없음, entries 없음). agentskills.io spec 의 `<name>/SKILL.md`
    // 디렉토리 강제 자리.
    let tmp = tempfile::tempdir().expect("tmpdir");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    std::fs::write(project.join("not-a-dir.txt"), "ignored regular file")
        .expect("write regular file");

    // act
    let index = discover_skills_from_roots(Some(&project), None, &[]);

    // assert — 디렉토리 아닌 entry 는 *침묵* 으로 건너뜀.
    assert!(index.entries.is_empty());
    assert!(
        index.warnings.is_empty(),
        "non-directory entries must be silently skipped, got {:?}",
        index.warnings
    );
}
