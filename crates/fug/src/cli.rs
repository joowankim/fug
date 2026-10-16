//! fug 의 CLI 옵션 — clap derive (FUG-143 통합).
//!
//! 공통 9개 옵션은 `#[arg(global = true)]` 로 root `Cli` 에 두어 subcommand
//! 앞/뒤 어디서나 지정 가능. subcommand 별 전용 옵션은 각 `*Args` struct:
//! - `chat` — `--skill` / `--no-skills` / `--yolo`
//! - `task` — `--prompt` / `--prompt-file` / `--max-duration` / `--output-file`
//! - `login openai` — `--device` / `--auth-path`
//!
//! 무인자 `fug` → default chat 진입(D2). env 변수 진입은 `--api-key` 부재 시
//! `--model` prefix 기반으로 `app::shared::pick` + `build_llm_client` 자리에서 분기.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// `--model` 미명시 + config 부재 시 사용할 *최후 fallback* (FUG-36).
pub const DEFAULT_MODEL: &str = "claude-opus-4-7";

/// `--max-tokens` 미명시 + config 부재 시 *최후 fallback* (FUG-51). Anthropic
/// Messages API `max_tokens` *required* 자리 해소.
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

/// fug 의 명령행 옵션. clap derive — `Cli::parse()` 가 binary entry 의 첫 호출자.
///
/// `command` 부재 시 default chat 진입(D2). `Commands::Task` → 1-shot headless,
/// `Commands::Login` → OAuth login flow (chat/task 흐름 진입 부재).
#[derive(Parser, Debug)]
#[command(name = "fug", about = "fug — chat (TUI) / task (headless) agent CLI")]
pub struct Cli {
    /// LLM 모델 이름. 부재 시 `CLI > config > DEFAULT_MODEL` (app::shared::pick).
    #[arg(long, global = true)]
    pub model: Option<String>,

    /// system prompt — config / 코드 default 보다 우선.
    #[arg(long, global = true)]
    pub system_prompt: Option<String>,

    /// 최대 turn 수 — kernel B8 Hard-stop. 부재면 무제한.
    #[arg(long, global = true)]
    pub max_turns: Option<u32>,

    /// LLM provider 가 받을 `max_tokens` cap (FUG-51). 부재 시 CLI > config >
    /// [`DEFAULT_MAX_TOKENS`].
    #[arg(long, global = true, value_name = "N")]
    pub max_tokens: Option<u32>,

    /// 이전 session id — `<sessions_dir>/<id>.jsonl` 로드 후 재개 (η-2c).
    #[arg(long, global = true, value_name = "SESSION_ID")]
    pub resume: Option<String>,

    /// config TOML 경로. 부재 시 XDG config dir 시도, 그것도 부재 시 코드 default.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// session 파일 디렉토리 override (기본: `dirs::data_local_dir()/fug/sessions/`).
    #[arg(long, global = true, value_name = "DIR")]
    pub sessions_dir: Option<PathBuf>,

    /// LLM provider API key. 부재 시 `--model` prefix 기반 env 분기. flag 명시 시
    /// env 보다 우선. `hide_env_values` 로 --help / log 노출 차단.
    #[arg(long, global = true, hide_env_values = true)]
    pub api_key: Option<String>,

    /// default 4 tool (`bash`/`read`/`write`/`edit`) 등록 생략 (FUG-63).
    #[arg(long, global = true, default_value_t = false)]
    pub no_default_tools: bool,

    /// subcommand 진입 — 부재 시 default chat 흐름 (D2).
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// fug 의 subcommand (FUG-143). 부재 시 default chat.
#[derive(Subcommand, Debug)]
pub enum Commands {
    /// interactive TUI chat (default — 무인자 진입 자리).
    Chat(ChatArgs),
    /// 1-shot headless task — stdin/stdout/exit-code unix 도구 모델.
    Task(TaskArgs),
    /// OAuth login flow 진입 (FUG-130). 산출 token 은 codex 호환 schema 저장.
    Login {
        #[command(subcommand)]
        provider: LoginProvider,
    },
}

/// `chat` subcommand 전용 옵션.
#[derive(Args, Debug, Default)]
pub struct ChatArgs {
    /// 명시 skill 진입 (FUG-54) — `<name>/SKILL.md` 경로. repeatable, 우선순위
    /// 최강 (project + global override). 부재 시 빈 `Vec`.
    #[arg(long, value_name = "PATH", action = clap::ArgAction::Append)]
    pub skill: Vec<PathBuf>,

    /// skill discovery 전체 비활성화 (FUG-54). 격리 환경 / 자동 진입 차단 자리.
    #[arg(long, default_value_t = false)]
    pub no_skills: bool,

    /// 모든 권한 자동 허용 (위험성 명시 — FUG-67). config `[permission].auto_allow`
    /// + env `FUG_PERMISSION_AUTO_ALLOW=1` 와 OR 합성.
    #[arg(long, default_value_t = false)]
    pub yolo: bool,
}

/// `task` subcommand 전용 옵션.
#[derive(Args, Debug)]
pub struct TaskArgs {
    /// 단일 prompt 문자열. `--prompt-file` 와 상호 배타.
    #[arg(long, conflicts_with = "prompt_file")]
    pub prompt: Option<String>,

    /// prompt 파일 경로. `--prompt` 와 상호 배타.
    #[arg(long, value_name = "PATH", conflicts_with = "prompt")]
    pub prompt_file: Option<PathBuf>,

    /// 외부 timeout 초 (1-shot watcher). 부재 시 무제한.
    #[arg(long, value_name = "SECS")]
    pub max_duration: Option<u64>,

    /// 결과를 stdout 대신 파일에 기록.
    #[arg(long, value_name = "PATH")]
    pub output_file: Option<PathBuf>,
}

/// `login` 의 provider 선택 — FUG-130 은 OpenAI 만. Anthropic 동등 진입은
/// ToS 명문 금지 (FUG-127 D6).
#[derive(Subcommand, Debug)]
pub enum LoginProvider {
    /// OpenAI / ChatGPT subscription OAuth login.
    Openai(OpenAiLoginArgs),
}

/// `login openai` 의 옵션. 부재 시 browser callback + `~/.codex/auth.json` 저장.
#[derive(Args, Debug)]
pub struct OpenAiLoginArgs {
    /// device-code flow 명시 (RFC 8628). 부재 시 browser callback (PKCE +
    /// loopback listener) — headless 환경 진입 자리.
    #[arg(long, default_value_t = false)]
    pub device: bool,

    /// token 저장 path override. 부재 시 `~/.codex/auth.json` (codex CLI 호환).
    #[arg(long, value_name = "PATH")]
    pub auth_path: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_subcommand_defaults_to_chat() {
        // D2 — 무인자 `fug` → command None (main 이 chat 진입).
        let cli = Cli::try_parse_from(["fug"]).expect("minimum invocation parses");
        assert!(cli.command.is_none());
        // --model 은 Option — 미명시 시 None (pick_model 이 default 적용).
        assert!(cli.model.is_none());
    }

    #[test]
    fn global_model_propagates_before_and_after_subcommand() {
        // D8 — 공통 9개는 global → subcommand 앞/뒤 어디서나.
        let before = Cli::try_parse_from(["fug", "--model", "claude-x", "chat"]).expect("parse");
        let after = Cli::try_parse_from(["fug", "chat", "--model", "claude-x"]).expect("parse");
        assert_eq!(Some("claude-x".to_string()), before.model);
        assert_eq!(Some("claude-x".to_string()), after.model);
        assert!(matches!(before.command, Some(Commands::Chat(_))));
    }

    #[test]
    fn chat_subcommand_parses_chat_args() {
        // chat 전용 flag (--skill / --yolo) 는 `fug chat ...` 자리.
        let cli = Cli::try_parse_from(["fug", "chat", "--skill", "/a/SKILL.md", "--yolo"])
            .expect("parse");
        let Some(Commands::Chat(args)) = cli.command else {
            panic!("expected Chat");
        };
        assert_eq!(vec![PathBuf::from("/a/SKILL.md")], args.skill);
        assert!(args.yolo);
        assert!(!args.no_skills);
    }

    #[test]
    fn task_subcommand_parses_prompt() {
        let cli = Cli::try_parse_from(["fug", "task", "--prompt", "do it"]).expect("parse");
        let Some(Commands::Task(args)) = cli.command else {
            panic!("expected Task");
        };
        assert_eq!(Some("do it".to_string()), args.prompt);
        assert!(args.prompt_file.is_none());
    }

    #[test]
    fn task_prompt_and_prompt_file_conflict() {
        // 상호 배타 — 동시 지정 시 clap 거부.
        let result = Cli::try_parse_from([
            "fug", "task", "--prompt", "x", "--prompt-file", "/p.md",
        ]);
        assert!(result.is_err(), "prompt + prompt-file 동시 지정은 거부");
    }

    #[test]
    fn no_default_tools_global_flag_parses() {
        // global flag — subcommand 와 무관하게 진입.
        let cli = Cli::try_parse_from(["fug", "--no-default-tools", "task", "--prompt", "x"])
            .expect("parse");
        assert!(cli.no_default_tools);
    }

    #[test]
    fn api_key_flag_optional_default_none_and_explicit_some() {
        let none = Cli::try_parse_from(["fug"]).expect("parse");
        assert!(none.api_key.is_none());
        let some = Cli::try_parse_from(["fug", "--api-key", "k"]).expect("parse");
        assert_eq!(Some("k".to_string()), some.api_key);
    }

    // ─── login subcommand (FUG-130 → fug 승격) ──────────────────────────

    #[test]
    fn login_openai_defaults_to_browser_flow() {
        let cli = Cli::try_parse_from(["fug", "login", "openai"]).expect("parse");
        let Some(Commands::Login { provider: LoginProvider::Openai(args) }) = cli.command else {
            panic!("expected Login openai");
        };
        assert!(!args.device);
        assert!(args.auth_path.is_none());
    }

    #[test]
    fn login_openai_device_flag_sets_device_true() {
        let cli =
            Cli::try_parse_from(["fug", "login", "openai", "--device"]).expect("parse");
        let Some(Commands::Login { provider: LoginProvider::Openai(args) }) = cli.command else {
            panic!("expected Login openai");
        };
        assert!(args.device);
    }

    #[test]
    fn login_openai_auth_path_overrides_default_location() {
        let cli = Cli::try_parse_from([
            "fug", "login", "openai", "--auth-path", "/tmp/x.json",
        ])
        .expect("parse");
        let Some(Commands::Login { provider: LoginProvider::Openai(args) }) = cli.command else {
            panic!("expected Login openai");
        };
        assert_eq!(Some(PathBuf::from("/tmp/x.json")), args.auth_path);
    }
}
