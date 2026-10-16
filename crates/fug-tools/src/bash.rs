//! `bash` — shell command 실행 Tool. `sh -c <command>` 단일 process 자리.
//!
//! # 자리
//!
//! - `cancel_safety = Unsafe` — `Child::kill()` 후 partial side-effect 가능
//!   (외부 자리 / FS 자리). registry 차원 *application 측 정책* (Behavior::before_tool
//!   slot) 자연 합류.
//! - **truncate**: stdout / stderr 각 head 5KB + tail 5KB + marker (총 10KB
//!   keep). LLM context 폭발 방지 (§ 3 얕은 책임 — 추가 정책 application scope).
//! - **cancel 처리**: `kill_on_drop(true)` + `tokio::select!` cancel arm. select
//!   future drop 자리 child 자연 kill + reap (tokio background task).
//! - **single process 만** — fork / setpgid full process tree kill 자리는 Future
//!   Work (M5 — `nix` crate 의존 자리).
//! - **cwd / env explicit args 0** — 현재 cwd 만 (M10). Future Work.
//! - **Unix 가정** (`sh -c`) — Windows 자리 Future Work (M12).

use std::process::Stdio;
use std::sync::LazyLock;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

use async_trait::async_trait;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use fug_kernel::{Tool, ToolExecCtx};
use fug_types::{CancelSafety, ToolError, ToolSchema};

use crate::truncate::truncate_head_tail;

const STREAM_HEAD_BYTES: usize = 5 * 1024;
const STREAM_TAIL_BYTES: usize = 5 * 1024;

pub const NAME: &str = "bash";
const TOOL_DESCRIPTION: &str =
    "Execute a shell command via `sh -c` in the current working directory.";

static SCHEMA: LazyLock<ToolSchema> = LazyLock::new(|| ToolSchema {
    name: NAME.into(),
    description: TOOL_DESCRIPTION.into(),
    input_schema: serde_json::to_string(&schema_for!(BashArgs))
        .expect("BashArgs schema must serialize"),
});

/// `bash` Tool 의 LLM wire args.
///
/// `#[non_exhaustive]` — *field 추가 비파괴 진화* 자리 (Future Work — `cwd` /
/// `env` 자리 자연 추가 자리). 외부 사용자 자리 [`BashArgs::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BashArgs {
    /// Shell command to execute via `sh -c`.
    pub command: String,
}

impl BashArgs {
    /// 필수 field (`command`) 만 받는 constructor — `#[non_exhaustive]` 자리
    /// 외부 사용자 진입점.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
        }
    }
}

/// `bash` Tool 의 LLM wire output.
///
/// 4 field — *Claude Code 정합* 자리 (`exit_code: Option<i32>` + `signal:
/// Option<i32>` 자리 분리). `exit_code` 자리 `None` 자리 = signal-terminated
/// (Unix), `signal` 자리 = signal 번호 (Windows 자리 항상 None).
///
/// stdout / stderr 모두 head + tail truncate 적용 (총 10KB keep per field).
///
/// `#[non_exhaustive]` — 외부 사용자 자리 [`BashOutput::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BashOutput {
    /// Truncated stdout (head 5KB + tail 5KB + marker if exceeded).
    pub stdout: String,
    /// Truncated stderr (head 5KB + tail 5KB + marker if exceeded).
    pub stderr: String,
    /// Process exit code. `None` = signal-terminated (see [`Self::signal`]).
    pub exit_code: Option<i32>,
    /// Signal that terminated the process (Unix only). `None` on Windows or
    /// when the process exited normally with a code.
    pub signal: Option<i32>,
}

impl BashOutput {
    /// 4 필수 field constructor.
    pub fn new(
        stdout: impl Into<String>,
        stderr: impl Into<String>,
        exit_code: Option<i32>,
        signal: Option<i32>,
    ) -> Self {
        Self {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            signal,
        }
    }
}

/// `bash` Tool — `sh -c <command>` 자리.
#[derive(Default)]
pub struct BashTool;

#[async_trait]
impl Tool for BashTool {
    type Args = BashArgs;
    type Details = BashOutput;

    fn name(&self) -> &str {
        NAME
    }

    fn schema(&self) -> ToolSchema {
        SCHEMA.clone()
    }

    fn cancel_safety(&self) -> CancelSafety {
        CancelSafety::Unsafe
    }

    async fn execute(
        &self,
        args: Self::Args,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        let child = Command::new("sh")
            .arg("-c")
            .arg(&args.command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| ToolError::execution(format!("bash spawn failed: {e}")))?;

        let cancel = ctx.cancel.clone();
        let output = tokio::select! {
            res = child.wait_with_output() => res.map_err(|e| ToolError::execution(format!("bash wait failed: {e}")))?,
            _ = cancel.cancelled() => {
                // wait_with_output future drop → child drop → kill_on_drop 발동
                // (tokio background task 가 SIGKILL + reap, zombie 자연 회피).
                return Err(ToolError::Cancelled);
            }
        };

        let stdout = truncate_head_tail(
            &String::from_utf8_lossy(&output.stdout),
            STREAM_HEAD_BYTES,
            STREAM_TAIL_BYTES,
        );
        let stderr = truncate_head_tail(
            &String::from_utf8_lossy(&output.stderr),
            STREAM_HEAD_BYTES,
            STREAM_TAIL_BYTES,
        );
        let (exit_code, signal) = split_exit_status(&output.status);

        Ok(BashOutput::new(stdout, stderr, exit_code, signal))
    }
}

/// `ExitStatus` 자리 `(exit_code, signal)` 자리 분리. Unix 자리 signal 자리
/// `std::os::unix::process::ExitStatusExt::signal()` 자리 활용. Windows 자리
/// signal 자리 항상 `None` (cfg gate 자리 자연).
#[cfg(unix)]
fn split_exit_status(status: &std::process::ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), status.signal())
}

#[cfg(not(unix))]
fn split_exit_status(status: &std::process::ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), None)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::time::Duration;

    use fug_types::ToolCallId;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn ctx_token() -> (CancellationToken, ToolCallId) {
        (CancellationToken::new(), ToolCallId("c_bash".into()))
    }

    #[tokio::test]
    async fn bash_echo_hello_returns_stdout() {
        // arrange
        let tool = BashTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("echo hello");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!("hello\n", out.stdout);
        assert_eq!("", out.stderr);
        assert_eq!(Some(0), out.exit_code);
        assert_eq!(None, out.signal);
    }

    #[tokio::test]
    async fn bash_nonzero_exit_propagates_exit_code() {
        // arrange
        let tool = BashTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("exit 7");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!(Some(7), out.exit_code);
        assert_eq!(None, out.signal);
    }

    #[tokio::test]
    async fn bash_stderr_returns_stderr_field() {
        // arrange
        let tool = BashTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("echo problem 1>&2");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!("problem\n", out.stderr);
        assert_eq!("", out.stdout);
    }

    #[tokio::test]
    async fn bash_large_stdout_truncated_with_marker() {
        // arrange — 20KB stdout (5KB head + 5KB tail keep + marker).
        let tool = BashTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("yes hi | head -c 20000");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert!(
            out.stdout.contains("bytes omitted"),
            "marker must appear. got len: {}",
            out.stdout.len(),
        );
        assert!(
            out.stdout.len() < 12 * 1024,
            "truncated stdout must be < ~12KB. got len: {}",
            out.stdout.len(),
        );
    }

    #[tokio::test]
    async fn bash_cancel_terminates_long_running_command() {
        // arrange
        let tool = BashTool;
        let cancel = CancellationToken::new();
        let call_id = ToolCallId("c_bash_cancel".into());
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("sleep 60");

        // act — 100ms 후 cancel 발동.
        let cancel_clone = cancel.clone();
        let aborter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel_clone.cancel();
        });
        let result =
            tokio::time::timeout(Duration::from_secs(3), tool.execute(args, &ctx)).await;
        let _ = aborter.await;

        // assert — timeout 안 종료 + ToolError::Cancelled.
        let outcome = result.expect("execute returns within 3s after cancel");
        assert!(
            matches!(outcome, Err(ToolError::Cancelled)),
            "cancel → ToolError::Cancelled. got: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn bash_signal_terminated_returns_signal_field() {
        // arrange — sh 자리 자체 SIGKILL (`$$` = shell PID). 자연 자리 exit_code
        // = None + signal = Some(9) — Claude Code 정합 wire 자리 회귀.
        let tool = BashTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = BashArgs::new("kill -9 $$");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!(None, out.exit_code);
        assert_eq!(Some(9), out.signal);
    }

    #[test]
    fn bash_args_new_carries_command_into_struct() {
        // arrange + act
        let actual = BashArgs::new("echo hi");

        // assert
        assert_eq!("echo hi", actual.command);
    }

    #[test]
    fn bash_output_new_carries_all_fields() {
        // arrange + act
        let actual = BashOutput::new("out", "err", Some(0), None);

        // assert
        assert_eq!("out", actual.stdout);
        assert_eq!("err", actual.stderr);
        assert_eq!(Some(0), actual.exit_code);
        assert_eq!(None, actual.signal);
    }

    #[test]
    fn bash_tool_metadata_returns_expected_values() {
        // arrange — Tool trait method 자리 회귀 + SCHEMA LazyLock init 자연 trigger.
        let tool = BashTool;

        // act
        let actual_name = tool.name();
        let actual_cancel_safety = tool.cancel_safety();
        let actual_schema = tool.schema();

        // assert
        assert_eq!("bash", actual_name);
        assert_eq!(CancelSafety::Unsafe, actual_cancel_safety);
        assert_eq!("bash", actual_schema.name);
        assert!(
            actual_schema.input_schema.contains("command"),
            "schema must declare 'command' field. got: {}",
            actual_schema.input_schema,
        );
    }
}
