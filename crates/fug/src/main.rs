//! `fug` binary entry — chat (TUI) / task (headless) / login subcommand dispatch.
//!
//! 흐름: `Cli::parse()` → `command` 분기.
//! - `None` / `Chat` → `AppConfig::load` → `app::chat::App::run` (TUI).
//! - `Task` → `TaskConfig::load` → `app::task::run` → exit code.
//! - `Login` → `openai_login::run_login` (config 로드 없이).
//!
//! 공통 9개 옵션은 global (`cli` 에서 직접 read), subcommand 전용은 각 `*Args`.

use std::process::ExitCode;

use clap::Parser;

use fug::app::chat::App;
use fug::app::task;
use fug::cli::{ChatArgs, Cli, Commands, LoginProvider, OpenAiLoginArgs, TaskArgs};
use fug::config::FugConfig;
use fug::openai_login;

#[tokio::main]
async fn main() -> ExitCode {
    let mut cli = Cli::parse();
    // command 를 take 해 cli 에서 분리 — 이후 `&cli` 는 global 옵션 전용 read.
    match cli.command.take() {
        Some(Commands::Login { provider }) => run_login(provider).await,
        Some(Commands::Task(args)) => run_task(&cli, args).await,
        Some(Commands::Chat(args)) => run_chat(&cli, args).await,
        // D2 — 무인자 `fug` → default chat (전용 flag 부재).
        None => run_chat(&cli, ChatArgs::default()).await,
    }
}

/// chat 진입 — fug.toml 로드 + resolve_chat 후 `App::run`. config 로드 실패 =
/// exit 2, run 실패 = 1.
async fn run_chat(cli: &Cli, args: ChatArgs) -> ExitCode {
    let config = match FugConfig::load(cli.config.as_deref()) {
        Ok(c) => c.resolve_chat(),
        Err(e) => {
            eprintln!("fug: config 로드 실패: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = App::run(cli, args, config).await {
        eprintln!("fug: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

/// task 진입 — fug.toml 로드 + resolve_task 후 `task::run`. outcome / error 가
/// exit code 결정.
async fn run_task(cli: &Cli, args: TaskArgs) -> ExitCode {
    let config = match FugConfig::load(cli.config.as_deref()) {
        Ok(c) => c.resolve_task(),
        Err(e) => {
            eprintln!("fug: config 로드 실패: {e}");
            return ExitCode::from(2);
        }
    };
    match task::run(cli, args, config).await {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("fug: {e}");
            ExitCode::from(e.as_exit_code() as u8)
        }
    }
}

/// login 진입 (FUG-130) — provider 별 OAuth flow. chat/task 흐름 진입 부재.
async fn run_login(provider: LoginProvider) -> ExitCode {
    match provider {
        LoginProvider::Openai(args) => run_openai_login(args).await,
    }
}

async fn run_openai_login(args: OpenAiLoginArgs) -> ExitCode {
    match openai_login::run_login(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fug: {e}");
            ExitCode::from(1)
        }
    }
}
