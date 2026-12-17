//! `run(cli, args, config) -> i32` — fug 의 task 진입 (1-shot headless).
//! `main.rs` 의 `Commands::Task` 분기가 호출.
//!
//! 1-shot 흐름:
//! 1. prompt 결정 (`--prompt` 또는 `--prompt-file`)
//! 2. config 는 main 에서 로드 후 주입 (TOML 또는 default)
//! 3. `build_llm_client` (app::shared::llm) + SessionPaths resolve + JsonlPersister
//! 4. SessionId 결정 (--resume 또는 generate("task")) + 선택 transcript 복원
//! 5. IdleTask builder + start(prompts)
//! 6. watcher tasks spawn (ctrl-c / --max-duration)
//! 7. outcome 수령 + shutdown
//! 8. stdout (--output-file) / stderr 분리 emit + exit code
//!
//! 책임별 sub-module:
//! - `prompt` — `resolve_prompt`
//! - `build` — `IdleTaskParams` + `build_idle_task` + `build_prompts` + `build_task_tool_registry`
//! - `watcher` — `spawn_signal_watcher` + `spawn_duration_watcher`
//!
//! 공유 helper 는 `app::shared` — `pick` (CLI>config>default), `session`
//! (`SessionPaths` + `generate_session_id`), `mcp` (register), `llm` (LLM 구성 —
//! FUG-141 추출 → FUG-146 흡수).

mod build;
mod permission;
mod prompt;
mod watcher;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_loop::task::{IdleTask, TaskOutcome};
use fug_tools::mcp::McpServer;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};

use crate::app::shared::llm::build_llm_client;
use crate::app::shared::mcp;
use crate::app::shared::pick::{pick_max_duration, pick_max_tokens, pick_model, pick_system_prompt};
use crate::app::shared::session::{generate_session_id, SessionPaths};
use crate::cli::{Cli, TaskArgs};
use crate::config::TaskConfig;
use crate::error::{stop_exit_code, AppError, Result};

use self::build::{build_idle_task, build_prompts, build_task_tool_registry, IdleTaskParams};
use self::prompt::resolve_prompt;
use self::watcher::{spawn_duration_watcher, spawn_signal_watcher};

/// `prepare` 단계 산출 — `execute` 가 소비할 *조립 완료* 자원 묶음.
struct Prepared {
    idle: IdleTask<NoCustom>,
    initial: Vec<Committed<AgentMessage<NoCustom>>>,
    max_duration: Option<u64>,
    /// FUG-65 — MCP server handle 묶음. drop 순서 invariant — struct field 선언
    /// 순서대로 drop (Rust 1.0+) 라 `idle` 가 *먼저* drop → registry 안 tool 의
    /// peer reference 해제 → server handle 의 마지막 reference 보장.
    mcp_servers: Vec<Arc<McpServer>>,
}

/// task 진입 — `main` 의 `Commands::Task` 분기가 호출 후 exit code 로 종료.
///
/// 공통 옵션은 `cli` (global), task 전용은 `args` (`TaskArgs`), config 는 main 에서
/// 로드해 주입.
///
/// # Returns
///
/// process exit code — 0 (soft stop) / 1 (hard stop) / 2 (usage 오류).
///
/// # Errors
///
/// - `AppError::NoPrompt` — `--prompt` / `--prompt-file` 둘 다 부재.
/// - `AppError::Config` — `--prompt` + `--prompt-file` 동시 지정.
/// - `AppError::Io` — `--prompt-file` read / sessions_dir create / output_file write 실패.
/// - `AppError::PersisterLoad` — `--resume` 시 session jsonl load 실패.
pub async fn run(cli: &Cli, args: TaskArgs, config: TaskConfig) -> Result<i32> {
    let prompt = resolve_prompt(&args)?;
    let prepared = prepare(cli, &args, config).await?;
    let outcome = execute(prepared, prompt).await;
    finalize(outcome, args.output_file.as_deref())
}

/// setup phase — LLM / persister / session / IdleTask 조립. 진행 시그널
/// (started / model) 도 본 phase 에서 발사.
async fn prepare(cli: &Cli, args: &TaskArgs, config: TaskConfig) -> Result<Prepared> {
    let model = pick_model(cli.model.as_deref(), config.default.model.as_deref());
    let llm = build_llm_client(&model, cli.api_key.as_deref())?;

    let paths = SessionPaths::resolve(
        cli.sessions_dir.as_deref(),
        config.default.sessions_dir.as_deref(),
    )?;
    let persister = JsonlPersister::new(paths.dir());

    // SessionId + 선택 transcript 복원 — `--resume` 시 두 자리 묶음 결정.
    let (session, initial) = match &cli.resume {
        Some(id) => {
            let session = SessionId(id.clone());
            let initial = persister
                .load_session(&session)
                .await
                .map_err(|e| AppError::PersisterLoad(e.to_string()))?;
            (session, initial)
        }
        None => (generate_session_id("task"), Vec::new()),
    };

    let system_prompt = pick_system_prompt(
        cli.system_prompt.as_deref(),
        config.default.system_prompt.as_deref(),
    );
    let max_tokens = pick_max_tokens(cli.max_tokens, config.default.max_tokens);
    let mut tools = build_task_tool_registry(cli.no_default_tools);
    // FUG-65 — `.mcp.json` (project + global) 자동 로드 + 병렬 spawn + register.
    // partial failure 정합 — 잘못된 entry / spawn 실패는 warning + 그 server 만
    // skip. emit_mcp_warnings 가 startup 진행 신호 옆 자리.
    let (mcp_configs, mut mcp_warnings) = mcp::load_mcp_configs();
    let (mcp_servers, register_warnings) = mcp::register_mcp_tools(&mut tools, mcp_configs).await;
    mcp_warnings.extend(register_warnings);
    emit_mcp_warnings(&mcp_warnings);
    let tool_gate = Arc::new(permission::TaskPermissionGate::from_section(&config.permission));
    let idle = build_idle_task(IdleTaskParams {
        llm,
        persister,
        session: session.clone(),
        system_prompt,
        model: model.clone(),
        max_tokens,
        tools,
        tool_gate,
    })
    .await;

    eprintln!("[task] started — session: {}", session.0);
    eprintln!("[task] model: {model}");

    Ok(Prepared {
        idle,
        initial,
        max_duration: pick_max_duration(args.max_duration, config.default.max_duration),
        mcp_servers,
    })
}

/// MCP config load / register 단계의 warning 각 줄을 stderr 출력. `[task]
/// started` 진행 신호 옆 자리. 정상 흐름 (warning 0) 은 silent.
fn emit_mcp_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("[task] mcp warning: {warning}");
    }
}

/// run phase — start + watcher spawn + outcome 수령 + shutdown. self 소비.
async fn execute(prepared: Prepared, prompt: String) -> TaskOutcome<NoCustom> {
    let Prepared {
        idle,
        initial,
        max_duration,
        mcp_servers,
    } = prepared;

    let prompts = build_prompts(initial, prompt);
    let active = idle.start(prompts).await;

    let cancel_handle = active.cancel_handle();
    let signal_watcher = spawn_signal_watcher(cancel_handle.clone());
    let duration_watcher = max_duration
        .map(|secs| spawn_duration_watcher(cancel_handle.clone(), Duration::from_secs(secs)));

    let (outcome, idle) = active.outcome().await;
    signal_watcher.abort();
    if let Some(watcher) = duration_watcher {
        watcher.abort();
    }
    idle.shutdown().await;
    // FUG-65 — idle drop 직후 자리. idle 안 registry 가 *값 복제* 보관한 MCP
    // tool peer reference 가 *별 ownership* 이라 server 의 Arc 마지막 reference
    // 보장. Arc::try_unwrap 진입 후 graceful close.
    mcp::shutdown_mcp_servers(mcp_servers).await;

    outcome
}

/// emit phase — answer → stdout/file + stop_reason → stderr + exit code 매핑.
fn finalize(outcome: TaskOutcome<NoCustom>, output_file: Option<&Path>) -> Result<i32> {
    if let Some(answer) = &outcome.extracted {
        emit_output(output_file, answer)?;
    }
    eprintln!(
        "[task] stopped — reason: {:?}",
        outcome.run_outcome.stop_reason,
    );
    Ok(stop_exit_code(&outcome.run_outcome.stop_reason))
}

/// stdout 또는 --output-file 에 결과 기록. answer 끝에 newline 1개 추가.
fn emit_output(output_file: Option<&Path>, answer: &str) -> Result<()> {
    match output_file {
        Some(path) => {
            let mut file = std::fs::File::create(path)?;
            writeln!(file, "{answer}")?;
        }
        None => {
            let stdout = std::io::stdout();
            let mut handle = stdout.lock();
            writeln!(handle, "{answer}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn emit_output_writes_to_file_when_path_given() {
        // arrange
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("out.txt");

        // act
        emit_output(Some(&path), "answer body").expect("emit OK");

        // assert
        let contents = std::fs::read_to_string(&path).expect("read OK");
        assert_eq!("answer body\n", contents);
    }
}
