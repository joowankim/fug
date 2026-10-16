//! θ-app (FUG-143 흡수) — 실 Anthropic e2e 통합 (`app::task::run` 직접 호출).
//!
//! manual gate — `live_anthropic` cargo feature + `ANTHROPIC_API_KEY` env 필요.
//! CI 의 default features build 는 본 모듈 자체 cfg 로 skip → API key / 네트워크
//! 의존 0.
//!
//! 실행:
//! ```bash
//! ANTHROPIC_API_KEY=... cargo test -p fug \
//!     --features live_anthropic --test task_anthropic_live -- --nocapture
//! ```
//!
//! 시나리오: haiku 1 turn + `--output-file` → 파일에 짧은 텍스트 + exit code 0
//! (soft stop) + jsonl 파일에 user + assistant 메시지 2개 보유.

#![cfg(feature = "live_anthropic")]

use std::env;

use fug::app::task::run;
use fug::cli::{Cli, TaskArgs};
use fug::config::TaskConfig;
use fug_jsonl_persister::JsonlPersister;
use fug_kernel::Persister;
use fug_types::{AgentMessage, Committed, NoCustom};
use tempfile::TempDir;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";

#[tokio::test]
async fn live_anthropic_one_shot_writes_output_file_and_jsonl() {
    // arrange — ANTHROPIC_API_KEY + tempdir 의 sessions / output_file.
    let api_key = env::var("ANTHROPIC_API_KEY")
        .expect("set ANTHROPIC_API_KEY env to run --features live_anthropic test");
    let tmpdir = TempDir::new().expect("tempdir");
    let sessions_dir = tmpdir.path().join("sessions");
    let output_file = tmpdir.path().join("answer.txt");

    // 공통 9개는 global Cli, task 전용은 TaskArgs (FUG-143).
    let cli = Cli {
        model: Some(HAIKU_MODEL.into()),
        system_prompt: Some("You reply with exactly one short English word.".into()),
        max_turns: None,
        max_tokens: Some(64),
        resume: None,
        config: None,
        sessions_dir: Some(sessions_dir.clone()),
        api_key: Some(api_key),
        no_default_tools: false,
        command: None,
    };
    let args = TaskArgs {
        prompt: Some("Reply with just the single word: hello".into()),
        prompt_file: None,
        max_duration: Some(60),
        output_file: Some(output_file.clone()),
    };

    // act
    let exit_code = run(&cli, args, TaskConfig::default())
        .await
        .expect("run completes");

    // assert (1) — soft stop = 0 (NoToolCalls 정상 종료).
    assert_eq!(0, exit_code, "haiku 1 turn 정상 종료 = exit 0");

    // assert (2) — output_file 비어 있지 않음.
    let contents = std::fs::read_to_string(&output_file).expect("output_file readable");
    assert!(
        !contents.trim().is_empty(),
        "output_file 의 결과 텍스트 비어 있지 않아야 함. got: {contents:?}"
    );

    // assert (3) — jsonl 에 user + assistant 보유. session id 는 generate_session_id
    //   로 *runtime* 결정 — sessions_dir 안 *유일* jsonl 파일 read.
    let entries: Vec<_> = std::fs::read_dir(&sessions_dir)
        .expect("read_dir OK")
        .filter_map(|r| r.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    assert_eq!(1, entries.len(), "sessions_dir 에 jsonl 1 파일. got: {entries:?}");

    let session_file = entries[0].path();
    let session_id_str = session_file
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("file_stem")
        .to_string();
    let session = fug_types::SessionId(session_id_str);

    let verify_persister = JsonlPersister::new(&sessions_dir);
    let loaded: Vec<Committed<AgentMessage<NoCustom>>> = verify_persister
        .load_session(&session)
        .await
        .expect("load session");

    assert_eq!(2, loaded.len(), "user + assistant = 2 메시지. got: {loaded:?}");
    assert!(matches!(loaded[0].get(), AgentMessage::User(_)));
    assert!(matches!(loaded[1].get(), AgentMessage::Assistant(_)));
}
