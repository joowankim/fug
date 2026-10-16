//! Slash autocomplete 의 *entry 합성 + fuzzy 필터* (FUG-149).
//!
//! `fug chat` 의 `/`(line head) 입력 시 popup 에 띄울 후보 목록을 만든다. 표준
//! slash 명령([`crate::slash`] 의 5종) + 발견된 skill([`SkillIndex`]) 을
//! 합성하고([`all_entries`]), line-head slash 토큰으로 prefix → subsequence 2-tier
//! 매칭([`filter_entries`]) 한다. 순수 — I/O 없음, popup 상태는 호출측(event_loop)
//! 가 보유.

use crate::skill::SkillIndex;

/// popup 한 줄 — `/`-prefixed trigger 와 1줄 hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashEntry {
    /// 호출 토큰 (예 `/quit`, `/skill:planning-review`).
    pub trigger: String,
    /// 1줄 설명 — 표준 명령은 고정 문구, skill 은 frontmatter `description`(부재 시 "").
    pub hint: String,
}

/// 표준 slash 명령 5종의 `(trigger, hint)` — [`crate::slash::parse_slash`] 가
/// 인식하는 명령 집합과 1:1. 순서 = popup 표시 순서(표준 먼저, 사용자 확정).
const STANDARD: &[(&str, &str)] = &[
    ("/quit", "finish current turn and exit"),
    ("/clear", "not supported — fork via --resume"),
    ("/compact", "runtime toggle not yet supported"),
    ("/help", "show help"),
    ("/save", "auto-saved each commit"),
];

/// 표준 명령 entry — [`STANDARD`] 선언 순 고정.
fn standard_entries() -> Vec<SlashEntry> {
    STANDARD
        .iter()
        .map(|(trigger, hint)| SlashEntry {
            trigger: (*trigger).to_string(),
            hint: (*hint).to_string(),
        })
        .collect()
}

/// skill entry — `/skill:<name>` + frontmatter `description`(부재 시 ""), name
/// 알파벳 순(HashMap 순서 비결정성 제거).
fn skill_entries(index: &SkillIndex) -> Vec<SlashEntry> {
    let mut names: Vec<&String> = index.entries.keys().collect();
    names.sort();
    names
        .into_iter()
        .map(|name| SlashEntry {
            trigger: format!("/skill:{name}"),
            hint: index.entries[name].description.clone().unwrap_or_default(),
        })
        .collect()
}

/// popup 전체 후보 — 표준 5 먼저, 그 뒤 skill(이름순).
pub fn all_entries(index: &SkillIndex) -> Vec<SlashEntry> {
    let mut entries = standard_entries();
    entries.extend(skill_entries(index));
    entries
}

/// `query`(line-head slash 토큰, `/` 포함) 로 2-tier 매칭.
///
/// - 빈 `/`(query == "/") → 전체(모든 trigger 가 `/` prefix).
/// - tier1 = `trigger` 가 `query` 로 시작(prefix exact).
/// - tier2 = `query` 가 `trigger` 의 subsequence(순서 보존) 이고 tier1 아님.
/// - 반환 = tier1 ++ tier2, 각 tier 안 `entries` 원순서 보존(표준 먼저).
pub fn filter_entries(entries: &[SlashEntry], query: &str) -> Vec<SlashEntry> {
    let prefix = entries.iter().filter(|entry| entry.trigger.starts_with(query));
    let subseq = entries.iter().filter(|entry| {
        !entry.trigger.starts_with(query) && is_subsequence(query, &entry.trigger)
    });
    prefix.chain(subseq).cloned().collect()
}

/// `needle` 의 char 가 `haystack` 안에서 순서 보존하며 모두 등장하는지.
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut haystack_chars = haystack.chars();
    needle
        .chars()
        .all(|needle_char| haystack_chars.any(|hay_char| hay_char == needle_char))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::skill::{Skill, SkillIndex, SkillSource};

    use super::*;

    /// 최소 Skill — name + description 외 필드는 매칭 무관 default.
    fn skill(name: &str, description: Option<&str>) -> Skill {
        Skill {
            name: name.to_string(),
            description: description.map(str::to_string),
            body: String::new(),
            source: SkillSource::Project,
            tools: None,
            permissions: None,
            output_limits: None,
        }
    }

    /// 주어진 skill 들로 SkillIndex 조립.
    fn index_of(skills: Vec<Skill>) -> SkillIndex {
        let mut entries = HashMap::new();
        for skill in skills {
            entries.insert(skill.name.clone(), skill);
        }
        SkillIndex {
            entries,
            ..Default::default()
        }
    }

    /// 표시 편의 — trigger 만 뽑아 비교(순서 검증용).
    fn triggers(entries: &[SlashEntry]) -> Vec<String> {
        entries.iter().map(|entry| entry.trigger.clone()).collect()
    }

    // ─── 합성 ───────────────────────────────────────────────────────────

    #[test]
    fn standard_entries_has_five_known_commands() {
        // QA1 — 표준 5 명령 trigger + 비어있지 않은 hint.
        // arrange + act
        let actual = standard_entries();

        // assert
        let expected_triggers = vec!["/quit", "/clear", "/compact", "/help", "/save"];
        assert_eq!(expected_triggers, triggers(&actual));
        assert!(
            actual.iter().all(|entry| !entry.hint.is_empty()),
            "모든 표준 명령은 hint 보유"
        );
    }

    #[test]
    fn skill_entries_maps_name_to_trigger_and_description_sorted() {
        // QA2 — `/skill:<name>` + description, 이름 알파벳 순.
        // arrange — 의도적으로 역순 삽입.
        let index = index_of(vec![
            skill("tdd-cycle", Some("RED→GREEN→REFACTOR")),
            skill("code-review", Some("코드 리뷰")),
        ]);

        // act
        let actual = skill_entries(&index);

        // assert — name 순 정렬(code-review < tdd-cycle).
        let expected = vec![
            SlashEntry {
                trigger: "/skill:code-review".to_string(),
                hint: "코드 리뷰".to_string(),
            },
            SlashEntry {
                trigger: "/skill:tdd-cycle".to_string(),
                hint: "RED→GREEN→REFACTOR".to_string(),
            },
        ];
        assert_eq!(expected, actual);
    }

    #[test]
    fn skill_entry_without_description_has_empty_hint() {
        // QA2 — description None → hint "".
        // arrange
        let index = index_of(vec![skill("bare", None)]);

        // act
        let actual = skill_entries(&index);

        // assert
        assert_eq!("", actual[0].hint);
    }

    #[test]
    fn all_entries_lists_standard_before_skills() {
        // QA3 — 표준 5 먼저, 그 뒤 skill.
        // arrange
        let index = index_of(vec![skill("planning-review", Some("기획 검증"))]);

        // act
        let actual = all_entries(&index);

        // assert
        let expected = vec![
            "/quit",
            "/clear",
            "/compact",
            "/help",
            "/save",
            "/skill:planning-review",
        ];
        assert_eq!(expected, triggers(&actual));
    }

    // ─── 필터 ───────────────────────────────────────────────────────────

    #[test]
    fn empty_slash_query_returns_all_entries() {
        // QA4 — `/` 단독 → 전체.
        // arrange
        let index = index_of(vec![skill("planning-review", Some("기획 검증"))]);
        let entries = all_entries(&index);

        // act
        let actual = filter_entries(&entries, "/");

        // assert
        assert_eq!(triggers(&entries), triggers(&actual));
    }

    #[test]
    fn prefix_query_matches_skill_triggers() {
        // QA5 — `/sk` → 모든 `/skill:*` (표준엔 prefix 없음).
        // arrange
        let index = index_of(vec![
            skill("planning-review", Some("기획")),
            skill("tdd-cycle", Some("tdd")),
        ]);
        let entries = all_entries(&index);

        // act
        let actual = filter_entries(&entries, "/sk");

        // assert
        let expected = vec!["/skill:planning-review", "/skill:tdd-cycle"];
        assert_eq!(expected, triggers(&actual));
    }

    #[test]
    fn subsequence_query_matches_compact() {
        // QA6 — `/cmp` → `/compact` (prefix 아님, 순서보존 subsequence).
        // arrange
        let entries = all_entries(&SkillIndex::default());

        // act
        let actual = filter_entries(&entries, "/cmp");

        // assert
        assert_eq!(vec!["/compact"], triggers(&actual));
    }

    #[test]
    fn subsequence_query_matches_save() {
        // QA6 — `/sv` → `/save`.
        // arrange
        let entries = all_entries(&SkillIndex::default());

        // act
        let actual = filter_entries(&entries, "/sv");

        // assert
        assert_eq!(vec!["/save"], triggers(&actual));
    }

    #[test]
    fn prefix_matches_rank_before_subsequence_only() {
        // QA7 — tier1(prefix) 가 tier2(subsequence) 보다 앞.
        // arrange — `/c` 는 `/clear`/`/compact` prefix. subsequence 로도 다른 게
        // 잡히면 prefix 가 먼저 와야 함.
        let entries = all_entries(&SkillIndex::default());

        // act
        let actual = filter_entries(&entries, "/c");

        // assert — `/clear`, `/compact` 가 prefix(원순서) 로 선두.
        let actual_triggers = triggers(&actual);
        assert_eq!("/clear", actual_triggers[0]);
        assert_eq!("/compact", actual_triggers[1]);
    }

    #[test]
    fn no_match_query_returns_empty() {
        // QA8 — 매치 0 → 빈 vec.
        // arrange
        let entries = all_entries(&SkillIndex::default());

        // act
        let actual = filter_entries(&entries, "/zzz");

        // assert
        assert!(actual.is_empty());
    }
}
