//! skill dispatch — `compose_body` + `dispatch_skill_compose` + `DispatchOutcome`
//! enum (FUG-75 분리).
//!
//! 순수 분기 함수 — `RunLoop` 의 실 `IdleChat` / `ActiveChat` 의존을 *helper 추출*
//! 으로 우회 → 단위 검증 가능. caller (RunLoop) 가 결과 보고 active 상태 분기 +
//! `start_with_text` 또는 `follow_up_text` 호출 + 3 handle activate / deactivate.

use crate::app::chat::skill_output_limits::OutputLimits;
use crate::permission::SkillPermissions;

use super::SkillIndex;

/// `dispatch_skill_compose` 의 *순수 분기 결과*. `Compose { text, tools }` =
/// body + args 합성 완료 + skill 의 `tools:` 필드, `Unknown` = `SkillIndex` 에
/// name 부재 (caller 가 view.status 설정). run.rs 의 *실 `start_with_text` /
/// `follow_up_text` 호출* + `SkillPolicyHandle::activate` 는 caller 자리.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// 합성된 user message text + skill 의 `tools:` / `permissions:` 필드 (FUG-63,
    /// FUG-67). caller 가 `start_with_text` 또는 `follow_up_text` 인자로 text 전달,
    /// `SkillPolicyHandle::activate(set)` 호출, 그리고 (FUG-67 commit 4 자리)
    /// `SkillPermissionHandle::activate(perms)` 호출.
    Compose {
        /// LLM 에 전달될 user message text — body + 선택 args.
        text: String,
        /// skill frontmatter `tools:` 필드 — `SkillPolicyBehavior` 활성/비활성
        /// 결정 자리 (M5).
        tools: Option<Vec<String>>,
        /// skill frontmatter `permissions:` 필드 (FUG-67) — `SkillPermissionHandle`
        /// 활성/비활성 결정 자리 (commit 4).
        permissions: Option<SkillPermissions>,
        /// skill frontmatter `output_limits:` 필드 (FUG-64) —
        /// `SkillOutputLimitsHandle` 활성/비활성 결정 자리 (commit 5).
        output_limits: Option<OutputLimits>,
    },
    /// `SkillIndex` 에 name 부재 — caller 가 `"unknown skill: <name>"` 상태 라인
    /// 설정.
    Unknown,
}

/// body 끝 trailing whitespace trim + args 합성. D3 Pi 패턴.
///
/// `args` 부재 시 body 그대로. 존재 시 `<body trimmed>\n\nUser: <args>`.
pub fn compose_body(body: &str, args: Option<&str>) -> String {
    match args {
        Some(a) => format!("{}\n\nUser: {}", body.trim_end(), a),
        None => body.to_string(),
    }
}

/// skill index 검색 + body 합성. 순수 — `RunLoop` 의 실 chat 의존 0, 단위 검증
/// 가능. caller 가 결과 보고 active 상태 분기 + `start_with_text` 또는
/// `follow_up_text` 호출.
pub fn dispatch_skill_compose(
    name: &str,
    args: Option<&str>,
    index: &SkillIndex,
) -> DispatchOutcome {
    match index.entries.get(name) {
        Some(skill) => DispatchOutcome::Compose {
            text: compose_body(&skill.body, args),
            tools: skill.tools.clone(),
            permissions: skill.permissions.clone(),
            output_limits: skill.output_limits.clone(),
        },
        None => DispatchOutcome::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::app::chat::skill_output_limits::OutputLimits;
    use crate::skill::{Skill, SkillIndex, SkillSource};

    #[test]
    fn compose_body_args_present_appends_user_line() {
        // arrange + act + assert — A22.
        let actual = compose_body("body", Some("hi"));
        assert_eq!("body\n\nUser: hi", actual);
    }

    #[test]
    fn compose_body_args_absent_returns_body_as_is() {
        // arrange + act + assert — A23.
        let actual = compose_body("body", None);
        assert_eq!("body", actual);
    }

    #[test]
    fn compose_body_trims_trailing_newline_before_separator() {
        // arrange — body 끝 newline 있어도 합성 결과 이중 `\n\n` 단일화.
        let actual = compose_body("body\n", Some("hi"));

        // assert — A24.
        assert_eq!("body\n\nUser: hi", actual);
    }

    #[test]
    fn dispatch_skill_compose_unknown_name_returns_unknown() {
        // arrange — 빈 index.
        let index = SkillIndex::default();

        // act
        let actual = dispatch_skill_compose("nonexistent", None, &index);

        // assert — A21.
        assert_eq!(DispatchOutcome::Unknown, actual);
    }

    #[test]
    fn dispatch_skill_compose_known_name_returns_compose_with_args() {
        // arrange — index 에 "foo" skill 등록 (tools 키 부재 자리).
        let mut index = SkillIndex::default();
        index.entries.insert(
            "foo".to_string(),
            Skill {
                name: "foo".to_string(),
                description: None,
                body: "body".to_string(),
                source: SkillSource::Project,
                tools: None,
                permissions: None,
                output_limits: None,
            },
        );

        // act
        let actual = dispatch_skill_compose("foo", Some("hi"), &index);

        // assert — A20: body + args 합성 + tools None (모든 tool 허용 자리).
        let expected = DispatchOutcome::Compose {
            text: "body\n\nUser: hi".to_string(),
            tools: None,
            permissions: None,
            output_limits: None,
        };
        assert_eq!(expected, actual);
    }

    #[test]
    fn dispatch_skill_compose_with_tools_propagates_tools_field() {
        // arrange — tools 키 보유 skill (FUG-63).
        let mut index = SkillIndex::default();
        index.entries.insert(
            "bar".to_string(),
            Skill {
                name: "bar".to_string(),
                description: None,
                body: "body".to_string(),
                source: SkillSource::Project,
                tools: Some(vec!["read".to_string(), "edit".to_string()]),
                permissions: None,
                output_limits: None,
            },
        );

        // act
        let actual = dispatch_skill_compose("bar", None, &index);

        // assert — caller (RunLoop) 가 set 변환 + SkillPolicyHandle::activate 자리.
        let expected = DispatchOutcome::Compose {
            text: "body".to_string(),
            tools: Some(vec!["read".to_string(), "edit".to_string()]),
            permissions: None,
            output_limits: None,
        };
        assert_eq!(expected, actual);
    }

    #[test]
    fn dispatch_skill_compose_propagates_output_limits_field() {
        // arrange — output_limits 키 보유 skill.
        let mut index = SkillIndex::default();
        let mut per_tool = HashMap::new();
        per_tool.insert("bash".to_string(), 204_800);
        let limits = OutputLimits::new(Some(51_200), per_tool);
        index.entries.insert(
            "baz".to_string(),
            Skill {
                name: "baz".to_string(),
                description: None,
                body: "body".to_string(),
                source: SkillSource::Project,
                tools: None,
                permissions: None,
                output_limits: Some(limits.clone()),
            },
        );

        // act
        let actual = dispatch_skill_compose("baz", None, &index);

        // assert — caller (RunLoop, commit 5) 가 SkillOutputLimitsHandle::activate 자리.
        let expected = DispatchOutcome::Compose {
            text: "body".to_string(),
            tools: None,
            permissions: None,
            output_limits: Some(limits),
        };
        assert_eq!(expected, actual);
    }
}
