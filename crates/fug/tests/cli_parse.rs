//! `Cli::try_parse_from` 의 통합 테스트 — global 옵션 / subcommand / negative.
//!
//! FUG-143 — `--model` 은 `Option<String>` (default 는 `pick_model` 자리),
//! 공통 9개는 `#[arg(global = true)]`, chat 전용(`--skill`/`--no-skills`)은
//! `fug chat` subcommand 의 `ChatArgs`. env 변수 직접 검증은 *수동 검증* 자리.

use std::path::PathBuf;

use clap::Parser;
use fug::cli::{Cli, Commands};

#[test]
fn cli_with_api_key_only_leaves_model_none() {
    // FUG-143 — --model 미명시 → None (default 는 pick_model 자리, clap default 부재).
    let cli = Cli::try_parse_from(["fug", "--api-key", "sk-test"]).expect("parse OK");

    assert!(cli.model.is_none());
    assert_eq!(cli.api_key.as_deref(), Some("sk-test"));
}

#[test]
fn cli_optional_flags_default_to_none() {
    let cli = Cli::try_parse_from(["fug", "--api-key", "k"]).expect("parse OK");

    assert!(cli.system_prompt.is_none());
    assert!(cli.max_turns.is_none());
    assert!(cli.max_tokens.is_none());
    assert!(cli.resume.is_none());
    assert!(cli.config.is_none());
    assert!(cli.sessions_dir.is_none());
}

#[test]
fn cli_model_override() {
    let cli = Cli::try_parse_from(["fug", "--model", "claude-sonnet-4-6", "--api-key", "k"])
        .expect("parse OK");

    assert_eq!(cli.model.as_deref(), Some("claude-sonnet-4-6"));
}

#[test]
fn cli_max_turns_numeric_parses() {
    let cli =
        Cli::try_parse_from(["fug", "--max-turns", "50", "--api-key", "k"]).expect("parse OK");
    assert_eq!(cli.max_turns, Some(50));
}

#[test]
fn cli_max_turns_invalid_fails() {
    let result = Cli::try_parse_from(["fug", "--max-turns", "abc", "--api-key", "k"]);
    assert!(result.is_err());
}

#[test]
fn cli_max_tokens_numeric_parses() {
    let cli =
        Cli::try_parse_from(["fug", "--max-tokens", "8192", "--api-key", "k"]).expect("parse OK");
    assert_eq!(Some(8192), cli.max_tokens);
}

#[test]
fn cli_max_tokens_invalid_fails() {
    let result = Cli::try_parse_from(["fug", "--max-tokens", "-1", "--api-key", "k"]);
    assert!(result.is_err());
}

#[test]
fn cli_resume_with_session_id() {
    let cli = Cli::try_parse_from(["fug", "--resume", "chat_20260523_001", "--api-key", "k"])
        .expect("parse OK");
    assert_eq!(cli.resume.as_deref(), Some("chat_20260523_001"));
}

#[test]
fn cli_config_and_sessions_dir_paths() {
    let cli = Cli::try_parse_from([
        "fug",
        "--config",
        "/tmp/my-config.toml",
        "--sessions-dir",
        "/tmp/sessions",
        "--api-key",
        "k",
    ])
    .expect("parse OK");

    assert_eq!(cli.config, Some(PathBuf::from("/tmp/my-config.toml")));
    assert_eq!(cli.sessions_dir, Some(PathBuf::from("/tmp/sessions")));
}

#[test]
fn cli_system_prompt_string() {
    let cli = Cli::try_parse_from(["fug", "--system-prompt", "You are concise.", "--api-key", "k"])
        .expect("parse OK");
    assert_eq!(cli.system_prompt.as_deref(), Some("You are concise."));
}

#[test]
fn chat_skill_flag_repeatable_collects_into_vec() {
    // FUG-54/143 — --skill 은 chat subcommand 전용. repeatable, 두번 진입 시 Vec 2개.
    let cli = Cli::try_parse_from([
        "fug",
        "chat",
        "--skill",
        "/tmp/x/SKILL.md",
        "--skill",
        "/tmp/y/SKILL.md",
    ])
    .expect("parse OK");

    let Some(Commands::Chat(args)) = cli.command else {
        panic!("expected Chat");
    };
    let expected = vec![
        PathBuf::from("/tmp/x/SKILL.md"),
        PathBuf::from("/tmp/y/SKILL.md"),
    ];
    assert_eq!(expected, args.skill);
}

#[test]
fn chat_no_skills_flag_sets_true() {
    let cli = Cli::try_parse_from(["fug", "chat", "--no-skills"]).expect("parse OK");
    let Some(Commands::Chat(args)) = cli.command else {
        panic!("expected Chat");
    };
    assert!(args.no_skills);
}

#[test]
fn chat_skill_default_empty_and_no_skills_false() {
    let cli = Cli::try_parse_from(["fug", "chat"]).expect("parse OK");
    let Some(Commands::Chat(args)) = cli.command else {
        panic!("expected Chat");
    };
    assert!(args.skill.is_empty());
    assert!(!args.no_skills);
}
