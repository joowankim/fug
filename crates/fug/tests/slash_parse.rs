//! `parse_slash` 의 통합 테스트 — 5 표준 명령 + `Unknown` + 인자 parse +
//! leading whitespace + edge case.

use fug::slash::{parse_slash, SlashCommand};

#[test]
fn slash_quit_parses() {
    assert_eq!(parse_slash("/quit"), Some(SlashCommand::Quit));
}

#[test]
fn slash_clear_parses() {
    assert_eq!(parse_slash("/clear"), Some(SlashCommand::Clear));
}

#[test]
fn slash_help_parses() {
    assert_eq!(parse_slash("/help"), Some(SlashCommand::Help));
}

#[test]
fn slash_save_parses() {
    assert_eq!(parse_slash("/save"), Some(SlashCommand::Save));
}

#[test]
fn slash_compact_without_arg_defaults_keep_last_none() {
    // arrange + act
    let result = parse_slash("/compact");

    // assert — args 부재 시 None default (호출측이 config 또는 코드 default 결정).
    assert_eq!(result, Some(SlashCommand::Compact { keep_last: None }));
}

#[test]
fn slash_compact_with_numeric_arg_parses_keep_last() {
    assert_eq!(
        parse_slash("/compact 10"),
        Some(SlashCommand::Compact { keep_last: Some(10) })
    );
}

#[test]
fn slash_compact_with_non_numeric_arg_falls_back_to_none() {
    // arrange — non-numeric args 는 silent fallback.
    let result = parse_slash("/compact abc");

    // assert
    assert_eq!(result, Some(SlashCommand::Compact { keep_last: None }));
}

#[test]
fn slash_unknown_command_wraps_name() {
    // arrange + act
    let result = parse_slash("/foo");

    // assert — 5 표준 외 = Unknown(cmd).
    assert_eq!(result, Some(SlashCommand::Unknown("foo".into())));
}

#[test]
fn slash_quit_with_trailing_args_still_quit() {
    // arrange — Quit 의 추가 args 는 무시.
    let result = parse_slash("/quit extra args");

    // assert
    assert_eq!(result, Some(SlashCommand::Quit));
}

#[test]
fn slash_leading_whitespace_is_trimmed() {
    assert_eq!(parse_slash("  /quit"), Some(SlashCommand::Quit));
}

#[test]
fn slash_only_solidus_is_unknown_empty() {
    // arrange — "/" 단독 = 사용자 실수 신호.
    let result = parse_slash("/");

    // assert
    assert_eq!(result, Some(SlashCommand::Unknown(String::new())));
}

#[test]
fn slash_solidus_then_whitespace_is_unknown_empty() {
    // arrange — "/ stuff" — `/` 뒤 즉시 whitespace = cmd 부재 신호.
    let result = parse_slash("/ stuff");

    // assert
    assert_eq!(result, Some(SlashCommand::Unknown(String::new())));
}

#[test]
fn slash_skill_with_args_parses_name_and_args() {
    // arrange — agentskills.io 의 colon 패턴: `/skill:<name> <args?>`.
    let actual = parse_slash("/skill:foo hello world");

    // assert — name = colon 뒤, args = whitespace 뒤 trim.
    let expected = Some(SlashCommand::Skill {
        name: "foo".to_string(),
        args: Some("hello world".to_string()),
    });
    assert_eq!(expected, actual);
}

#[test]
fn slash_skill_without_args_parses_name_none_args() {
    // arrange — args 부재 시 args = None.
    let actual = parse_slash("/skill:foo");

    // assert
    let expected = Some(SlashCommand::Skill {
        name: "foo".to_string(),
        args: None,
    });
    assert_eq!(expected, actual);
}

#[test]
fn slash_skill_empty_name_falls_back_to_unknown() {
    // arrange — `/skill:` 단독 = 사용자 실수 신호. 기존 `/` / `/ stuff` 의 Unknown 패턴 정합.
    let actual = parse_slash("/skill:");

    // assert — Unknown 의 inner 는 `skill:` (= cmd 그대로) 로 사용자 입력 신호 보존.
    let expected = Some(SlashCommand::Unknown("skill:".to_string()));
    assert_eq!(expected, actual);
}

#[test]
fn slash_skill_trailing_whitespace_args_becomes_none() {
    // arrange — args 가 whitespace 만이면 trim 후 empty → None.
    let actual = parse_slash("/skill:foo  ");

    // assert
    let expected = Some(SlashCommand::Skill {
        name: "foo".to_string(),
        args: None,
    });
    assert_eq!(expected, actual);
}
