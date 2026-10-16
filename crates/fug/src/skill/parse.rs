//! SKILL.md frontmatter parser — `parse_skill_md` + `parse_minimal_yaml` +
//! 3 inline value parser (`tools` / `permissions` / `output_limits`) + byte size
//! parser + 공통 helper `split_inline_list` (FUG-75 분리, FUG-71 산출 정합).
//!
//! *source 모름* 순수 함수 — caller (discovery) 가 [`SkillSource`] 와 조합해
//! [`Skill`] 조립. *얕은 책임* (§ 3) 자리.
//!
//! [`Skill`]: super::Skill
//! [`SkillSource`]: super::SkillSource

use std::path::Path;

use crate::app::chat::skill_output_limits::OutputLimits;
use crate::permission::{SkillPermissionRule, SkillPermissions};

use super::{FrontmatterFields, ParsedSkill, SkillParseError};

/// SKILL.md 1 파일을 parse — [`ParsedSkill`] 반환 (source 모름, caller 조립).
///
/// # 규칙
///
/// - 파일 첫 4 byte = `---\n` 필수, 이후 `\n---\n` 닫는 delimiter 필수.
/// - frontmatter 내부는 [`parse_minimal_yaml`] — `name:` / `description:` 2 키만.
/// - 디렉토리 명 (path.parent().file_name()) = frontmatter `name` strict
///   (case-sensitive). 불일치 시 [`SkillParseError::NameMismatch`].
/// - body = `\n---\n` 뒤 전체. 선행 whitespace 만 trim.
///
/// # Errors
///
/// [`SkillParseError`] variants.
pub fn parse_skill_md(path: &Path) -> Result<ParsedSkill, SkillParseError> {
    let content = std::fs::read_to_string(path)?;
    let dir_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .ok_or(SkillParseError::MissingName)?
        .to_string();

    if !content.starts_with("---\n") {
        return Err(SkillParseError::MissingFrontmatter);
    }
    let after = &content[4..];
    let end = after
        .find("\n---\n")
        .ok_or(SkillParseError::MissingFrontmatter)?;
    let yaml = &after[..end];
    let body_start = 4 + end + 5; // "---\n" + yaml + "\n---\n"
    let FrontmatterFields {
        name,
        description,
        tools,
        permissions,
        output_limits,
    } = parse_minimal_yaml(yaml)?;

    if name != dir_name {
        return Err(SkillParseError::NameMismatch {
            dir: dir_name,
            frontmatter: name,
        });
    }

    let body = content[body_start..].trim().to_string();
    Ok(ParsedSkill {
        name,
        description,
        body,
        tools,
        permissions,
        output_limits,
    })
}

/// frontmatter 안 *최소 YAML* parse — `name:` / `description:` / `tools:` /
/// `permissions:` / `output_limits:` 5 키 인식.
///
/// # `tools:` 형식 (FUG-63)
///
/// 2 형식 모두 동일 normalize — *bracket 제거 → comma split → trim*:
///
/// - `tools: read, edit` (comma-separated)
/// - `tools: [read, edit]` (bracket inline list)
///
/// 빈 list (`tools: []` / `tools:` value 0) → `Some(vec![])` (강한 격리, M4).
/// 키 부재 → `None` (모든 tool 허용, M5).
///
/// multi-line YAML list (`tools:\n  - read\n  - edit`) 형식은 M1 범위 밖 (L1) —
/// 본 parser 가 inline 만.
///
/// # 비책임
///
/// - quoted value (`name: "foo"`) 미지원 — value 가 그대로 `"foo"` (quote 포함).
/// - multi-line value (YAML `>` block scalar) 미지원 — 첫 줄만 인식.
/// - 다른 키 silent ignore (M1 의 *deps 0* 결정 정합).
///
/// # Errors
///
/// `name:` 키 부재 시 [`SkillParseError::MissingName`].
pub fn parse_minimal_yaml(yaml: &str) -> Result<FrontmatterFields, SkillParseError> {
    let mut name = None;
    let mut description = None;
    let mut tools = None;
    let mut permissions = None;
    let mut output_limits = None;
    for line in yaml.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("name:") {
            name = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("description:") {
            description = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("tools:") {
            tools = Some(parse_tools_inline(v.trim()));
        } else if let Some(v) = line.strip_prefix("permissions:") {
            permissions = Some(parse_permissions_inline(v.trim()));
        } else if let Some(v) = line.strip_prefix("output_limits:") {
            output_limits = Some(parse_output_limits_inline(v.trim()));
        }
    }
    let name = name.ok_or(SkillParseError::MissingName)?;
    Ok(FrontmatterFields {
        name,
        description,
        tools,
        permissions,
        output_limits,
    })
}

/// `permissions:` value 의 inline parsing (FUG-67 D3) — bracket 제거 → comma split
/// → `=` 분리 → trim → `Allow` / `Deny` enum 매핑.
///
/// # 형식
///
/// 2 형식 모두 동일 normalize (`tools:` 패턴 정합):
///
/// - `permissions: bash=deny, write=allow` (comma-separated)
/// - `permissions: [bash=deny, write=allow]` (bracket inline list)
///
/// 빈 value (`""` 또는 `"[]"`) → `Some(empty map)` (= 모든 category 부재 = fall
/// -through).
///
/// # silent ignore 자리
///
/// - **알 수 없는 action** (`bash=foo`): `Allow` / `Deny` 외 silent ignore (entries
///   진입 0). M1 silent mode 정합.
/// - **알 수 없는 category** (`bogus=deny`): entries 에 *그대로 진입* — `classify`
///   가 분기 자리에서 무영향 처리 (forward-compat).
/// - **`=` 부재 pair** (`bash`): silent ignore.
fn parse_permissions_inline(value: &str) -> SkillPermissions {
    let mut entries = std::collections::HashMap::new();
    for pair in split_inline_list(value) {
        let Some((category, action)) = pair.split_once('=') else {
            continue;
        };
        let category = category.trim();
        let action = action.trim();
        if category.is_empty() {
            continue;
        }
        let rule = match action {
            "allow" => SkillPermissionRule::Allow,
            "deny" => SkillPermissionRule::Deny,
            _ => continue,
        };
        entries.insert(category.to_string(), rule);
    }
    SkillPermissions::new(entries)
}

/// `tools:` value 의 inline list 파싱 — bracket 제거 → comma split → 항목 trim.
/// 빈 value (`""` 또는 `"[]"`) → `vec![]`.
fn parse_tools_inline(value: &str) -> Vec<String> {
    split_inline_list(value).map(str::to_string).collect()
}

/// `output_limits:` value 의 inline parsing (FUG-64 D2) — bracket 제거 → comma split
/// → `=` 분리 → trim → byte-size parse → `OutputLimits` 조립.
///
/// # 형식
///
/// 2 형식 모두 동일 normalize (`tools:` / `permissions:` 패턴 정합):
///
/// - `output_limits: default=50KB, bash=200KB` (comma-separated)
/// - `output_limits: [default=50KB, bash=200KB]` (bracket inline list)
///
/// `default` key 는 예약 — `OutputLimits.default` 로 진입, `per_tool` 미진입.
/// 다른 키는 모두 `per_tool` 진입 (builtin / MCP tool name 동일 자리).
///
/// 빈 value (`""` 또는 `"[]"`) → `Some(OutputLimits::default())` (모두 None,
/// passthrough — `permissions:` 패턴 정합).
///
/// # silent ignore 자리 (D14 정합)
///
/// - **byte-size parse 실패** (`bash=invalid`): entry 부재 (= passthrough)
/// - **`=` 부재 pair** (`bash`): silent ignore
/// - **빈 key** (`=200KB`): silent ignore
fn parse_output_limits_inline(value: &str) -> OutputLimits {
    let mut limits = OutputLimits::default();
    for pair in split_inline_list(value) {
        let Some((key, val)) = pair.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Some(bytes) = parse_byte_size(val.trim()) else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        if key == "default" {
            limits.default = Some(bytes);
        } else {
            limits.per_tool.insert(key.to_string(), bytes);
        }
    }
    limits
}

/// byte size literal parser — `K`/`KB`/`M`/`MB` suffix (case-insensitive, 1024
/// 단위, D3 정합) + 정수 직접 (bytes) 형식.
///
/// `B` suffix 도 정수 직접과 동일 의미. 알 수 없는 suffix 또는 음수 / non-integer
/// → `None` (caller 가 silent ignore — D14 정합).
fn parse_byte_size(s: &str) -> Option<usize> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    // 긴 suffix 우선 — `mb` 매칭이 `m` 매칭보다 앞.
    const SUFFIXES: &[(&str, usize)] = &[
        ("mb", 1024 * 1024),
        ("kb", 1024),
        ("m", 1024 * 1024),
        ("k", 1024),
        ("b", 1),
    ];
    for (suffix, mult) in SUFFIXES {
        if let Some(num_str) = lower.strip_suffix(suffix) {
            let num: usize = num_str.trim().parse().ok()?;
            return num.checked_mul(*mult);
        }
    }
    // suffix 부재 = bytes 직접.
    lower.parse::<usize>().ok()
}

/// inline list 자리의 공통 자리 — `tools:` / `permissions:` value 가 *bracket 형식*
/// (`[a, b]`) 또는 *plain* (`a, b`) 둘 다 진입. bracket 제거 → comma split → trim →
/// 빈 항목 filter 까지의 4 단계 묶음. caller (`parse_tools_inline` /
/// `parse_permissions_inline`) 가 각자 item-level parsing (split_once / to_string)
/// 진행.
fn split_inline_list(value: &str) -> impl Iterator<Item = &str> {
    value
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(value)
        .trim()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- parse_minimal_yaml 기본 + tools 필드 ----

    #[test]
    fn parse_minimal_yaml_name_only_returns_name_and_none_for_others() {
        // arrange — description / tools 키 부재.
        let yaml = "name: foo";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — name 만, description / tools 부재.
        assert_eq!("foo", actual.name);
        assert_eq!(None, actual.description);
        assert_eq!(None, actual.tools);
    }

    #[test]
    fn parse_minimal_yaml_missing_name_returns_error() {
        let actual = parse_minimal_yaml("description: only");
        assert!(matches!(actual, Err(SkillParseError::MissingName)));
    }

    #[test]
    fn parse_minimal_yaml_ignores_unknown_keys() {
        // arrange — name / description / tools 외 키 (FUG-67 의 future 자리 예약
        // `exclude_tools` 회피 — *진짜 무관 키* `globs` / `extra` 만) silent ignore.
        let yaml = "name: foo\nglobs: '*.rs'\nextra: bar";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — name 만 인식, 다른 키 0 영향.
        assert_eq!("foo", actual.name);
        assert_eq!(None, actual.description);
        assert_eq!(None, actual.tools);
    }

    #[test]
    fn parse_minimal_yaml_tools_inline_list_returns_vec() {
        // arrange — bracket inline list 형식 (FUG-63 M4).
        let yaml = "name: foo\ntools: [read, edit]";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — 2 항목 정합.
        assert_eq!(
            Some(vec!["read".to_string(), "edit".to_string()]),
            actual.tools,
        );
    }

    #[test]
    fn parse_minimal_yaml_tools_comma_separated_returns_vec() {
        // arrange — comma-separated 형식 (bracket 없음, FUG-63 M4).
        let yaml = "name: foo\ntools: read, edit";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — 2 항목 정합 (bracket 형식과 동일 normalize).
        assert_eq!(
            Some(vec!["read".to_string(), "edit".to_string()]),
            actual.tools,
        );
    }

    #[test]
    fn parse_minimal_yaml_tools_absent_returns_none() {
        // arrange — tools 키 부재 (FUG-63 M5 — 모든 tool 허용 의도).
        let yaml = "name: foo\ndescription: bar";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — None = 모든 tool 허용 (SkillPolicyBehavior 가 deactivate 자리).
        assert_eq!(None, actual.tools);
    }

    #[test]
    fn parse_minimal_yaml_tools_empty_list_returns_empty_vec() {
        // arrange — 빈 list (FUG-63 M4 — 강한 격리 = 모든 tool 차단).
        let yaml = "name: foo\ntools: []";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — Some(empty vec) ≠ None — 의미 다름 (M5 정합).
        assert_eq!(Some(Vec::<String>::new()), actual.tools);
    }

    #[test]
    fn parse_minimal_yaml_tools_whitespace_trimmed_in_items() {
        // arrange — bracket 안 항목 양옆 공백 (FUG-63 M4 — trim normalize).
        let yaml = "name: foo\ntools: [ read , edit ]";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — 공백 제거 후 2 항목.
        assert_eq!(
            Some(vec!["read".to_string(), "edit".to_string()]),
            actual.tools,
        );
    }

    // ---- FUG-67 — `permissions:` field parsing 자리 ----

    #[test]
    fn parse_minimal_yaml_permissions_inline_returns_map() {
        // arrange — comma-separated inline 형식 + 2 category.
        let yaml = "name: foo\npermissions: bash=deny, write=allow";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let perms = actual.permissions.expect("permissions present");
        assert_eq!(2, perms.entries.len());
        assert_eq!(Some(&SkillPermissionRule::Deny), perms.entries.get("bash"));
        assert_eq!(
            Some(&SkillPermissionRule::Allow),
            perms.entries.get("write"),
        );
    }

    #[test]
    fn parse_minimal_yaml_permissions_bracket_form_returns_map() {
        // arrange — bracket inline form (tools: 패턴 정합).
        let yaml = "name: foo\npermissions: [bash=deny, write=allow]";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let perms = actual.permissions.expect("permissions present");
        assert_eq!(2, perms.entries.len());
    }

    #[test]
    fn parse_minimal_yaml_permissions_absent_returns_none() {
        // arrange — 키 부재 (= config 정책만 적용).
        let yaml = "name: foo\ndescription: bar";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        assert_eq!(None, actual.permissions);
    }

    #[test]
    fn parse_minimal_yaml_permissions_empty_returns_some_empty_map() {
        // arrange — `permissions:` 값 부재 → Some(empty) ≠ None (의미 분리).
        let yaml = "name: foo\npermissions:";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let perms = actual.permissions.expect("permissions present (empty)");
        assert!(perms.entries.is_empty());
    }

    #[test]
    fn parse_minimal_yaml_permissions_whitespace_trimmed() {
        // arrange — `=` 양옆 + pair 사이 공백.
        let yaml = "name: foo\npermissions: bash = deny , write = allow";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let perms = actual.permissions.expect("permissions present");
        assert_eq!(Some(&SkillPermissionRule::Deny), perms.entries.get("bash"));
        assert_eq!(
            Some(&SkillPermissionRule::Allow),
            perms.entries.get("write"),
        );
    }

    #[test]
    fn parse_minimal_yaml_permissions_invalid_value_silent_ignore() {
        // arrange — `bash=foo` 자리 → Allow/Deny 외 silent ignore (entries 진입 0).
        let yaml = "name: foo\npermissions: bash=foo, write=allow";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — write 만 진입, bash 부재.
        let perms = actual.permissions.expect("permissions present");
        assert_eq!(1, perms.entries.len());
        assert!(!perms.entries.contains_key("bash"));
        assert_eq!(
            Some(&SkillPermissionRule::Allow),
            perms.entries.get("write"),
        );
    }

    #[test]
    fn parse_minimal_yaml_permissions_unknown_category_kept_for_forward_compat() {
        // arrange — alien category — entries 에 그대로 진입 (forward-compat).
        // before_tool 의 classify 가 분기 자리에서 무영향 처리.
        let yaml = "name: foo\npermissions: bogus=deny, bash=allow";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — 두 entries 모두 보존.
        let perms = actual.permissions.expect("permissions present");
        assert_eq!(2, perms.entries.len());
        assert_eq!(
            Some(&SkillPermissionRule::Deny),
            perms.entries.get("bogus"),
        );
    }

    // ---- FUG-64 — `output_limits:` field parsing 자리 ----

    #[test]
    fn parse_minimal_yaml_output_limits_inline_returns_map() {
        // arrange — comma-separated inline 형식 + default + 2 per_tool.
        let yaml = "name: foo\noutput_limits: default=50KB, bash=200KB, read=500KB";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — default + 2 per_tool 진입.
        let limits = actual.output_limits.expect("output_limits present");
        assert_eq!(Some(51_200), limits.default);
        assert_eq!(2, limits.per_tool.len());
        assert_eq!(Some(&204_800), limits.per_tool.get("bash"));
        assert_eq!(Some(&512_000), limits.per_tool.get("read"));
    }

    #[test]
    fn parse_minimal_yaml_output_limits_bracket_form_returns_map() {
        // arrange — bracket inline form (`tools:` / `permissions:` 패턴 정합).
        let yaml = "name: foo\noutput_limits: [default=50KB, bash=200KB]";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let limits = actual.output_limits.expect("output_limits present");
        assert_eq!(Some(51_200), limits.default);
        assert_eq!(Some(&204_800), limits.per_tool.get("bash"));
    }

    #[test]
    fn parse_minimal_yaml_output_limits_absent_returns_none() {
        // arrange — 키 부재 (= cap 미명시, passthrough).
        let yaml = "name: foo\ndescription: bar";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        assert_eq!(None, actual.output_limits);
    }

    #[test]
    fn parse_minimal_yaml_output_limits_empty_returns_some_default() {
        // arrange — `output_limits:` 값 부재 → Some(default) ≠ None (의미 분리,
        // `permissions:` 패턴 정합). default field 모두 None, per_tool empty.
        let yaml = "name: foo\noutput_limits:";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let limits = actual.output_limits.expect("output_limits present (empty)");
        assert_eq!(None, limits.default);
        assert!(limits.per_tool.is_empty());
    }

    #[test]
    fn parse_minimal_yaml_output_limits_invalid_size_silent_ignore() {
        // arrange — `bash=invalid` 자리 → byte-size parse 실패 silent ignore (D14).
        let yaml = "name: foo\noutput_limits: bash=invalid, read=100KB";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — read 만 진입, bash 부재.
        let limits = actual.output_limits.expect("output_limits present");
        assert_eq!(1, limits.per_tool.len());
        assert!(!limits.per_tool.contains_key("bash"));
        assert_eq!(Some(&102_400), limits.per_tool.get("read"));
    }

    #[test]
    fn parse_minimal_yaml_output_limits_mcp_tool_key_accepted() {
        // arrange — MCP tool name (builtin 외) 키 (D12 정합).
        let yaml = "name: foo\noutput_limits: read_file=100KB, delete_file=10KB";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert — MCP tool name 도 per_tool 진입.
        let limits = actual.output_limits.expect("output_limits present");
        assert_eq!(Some(&102_400), limits.per_tool.get("read_file"));
        assert_eq!(Some(&10_240), limits.per_tool.get("delete_file"));
    }

    #[test]
    fn parse_minimal_yaml_output_limits_whitespace_trimmed() {
        // arrange — `=` 양옆 + pair 사이 공백.
        let yaml = "name: foo\noutput_limits: default = 50KB , bash = 200KB";

        // act
        let actual = parse_minimal_yaml(yaml).expect("parses");

        // assert
        let limits = actual.output_limits.expect("output_limits present");
        assert_eq!(Some(51_200), limits.default);
        assert_eq!(Some(&204_800), limits.per_tool.get("bash"));
    }

    // ---- FUG-64 — `parse_byte_size` 자리 ----

    #[test]
    fn parse_byte_size_integer_returns_bytes() {
        assert_eq!(Some(1024), parse_byte_size("1024"));
        assert_eq!(Some(0), parse_byte_size("0"));
    }

    #[test]
    fn parse_byte_size_kb_uppercase_returns_1024_multiple() {
        assert_eq!(Some(50 * 1024), parse_byte_size("50KB"));
    }

    #[test]
    fn parse_byte_size_kb_lowercase_returns_1024_multiple() {
        assert_eq!(Some(50 * 1024), parse_byte_size("50kb"));
    }

    #[test]
    fn parse_byte_size_k_suffix_returns_1024_multiple() {
        // K 단독 suffix 도 KB 와 동일 (case-insensitive).
        assert_eq!(Some(50 * 1024), parse_byte_size("50K"));
    }

    #[test]
    fn parse_byte_size_mb_returns_1024_squared_multiple() {
        assert_eq!(Some(1024 * 1024), parse_byte_size("1MB"));
        assert_eq!(Some(2 * 1024 * 1024), parse_byte_size("2mb"));
    }

    #[test]
    fn parse_byte_size_b_suffix_returns_bytes_direct() {
        assert_eq!(Some(512), parse_byte_size("512B"));
        assert_eq!(Some(512), parse_byte_size("512b"));
    }

    #[test]
    fn parse_byte_size_invalid_returns_none() {
        // 알 수 없는 suffix / non-numeric / 음수 / GB (Future Work) — silent.
        assert_eq!(None, parse_byte_size("abc"));
        assert_eq!(None, parse_byte_size("50GB"));
        assert_eq!(None, parse_byte_size("-1KB"));
        assert_eq!(None, parse_byte_size(""));
        assert_eq!(None, parse_byte_size("50.5"));
    }
}
