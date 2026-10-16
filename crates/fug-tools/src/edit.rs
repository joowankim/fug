//! `edit` — 파일 substring 1회 치환 Tool. `cancel_safety = Unsafe`.
//!
//! # 자리
//!
//! - `cancel_safety = Unsafe` — read → write 합성 자리 라 write 위험 자연 합류.
//! - **단일 match 강제** (Claude Code 정합 M7) — `old_string` 의 count 가 정확히
//!   1 일 때만 OK. 0 / 2+ 는 `ToolError::InvalidArgs` (LLM 의 입력 자리
//!   self-correctable).
//! - **Future Work**: regex / all-match replace (M7 후속).

use std::path::PathBuf;
use std::sync::LazyLock;

use async_trait::async_trait;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use tokio::fs;

use fug_kernel::{Tool, ToolExecCtx};
use fug_types::{CancelSafety, ToolError, ToolSchema};

pub const NAME: &str = "edit";
const TOOL_DESCRIPTION: &str = "Replace a single occurrence of `old_string` with `new_string` \
                                in a file. Errors if zero or multiple matches.";

static SCHEMA: LazyLock<ToolSchema> = LazyLock::new(|| ToolSchema {
    name: NAME.into(),
    description: TOOL_DESCRIPTION.into(),
    input_schema: serde_json::to_string(&schema_for!(EditArgs))
        .expect("EditArgs schema must serialize"),
});

/// `edit` Tool 의 LLM wire args.
///
/// `#[non_exhaustive]` — *field 추가 비파괴 진화* (Future Work — `mode: Literal |
/// Regex | All` 자리). 외부 사용자 자리 [`EditArgs::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EditArgs {
    /// Absolute file path.
    pub path: PathBuf,
    /// Literal substring to find. Must match exactly once.
    pub old_string: String,
    /// Replacement string.
    pub new_string: String,
}

impl EditArgs {
    /// 3 필수 field constructor.
    pub fn new(
        path: impl Into<PathBuf>,
        old_string: impl Into<String>,
        new_string: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            old_string: old_string.into(),
            new_string: new_string.into(),
        }
    }
}

/// `edit` Tool 의 LLM wire output.
///
/// `#[non_exhaustive]` — 외부 사용자 자리 [`EditOutput::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EditOutput {
    pub bytes_written: usize,
}

impl EditOutput {
    /// 1 필수 field constructor.
    pub fn new(bytes_written: usize) -> Self {
        Self { bytes_written }
    }
}

/// `edit` Tool — read → single-match check → write.
#[derive(Default)]
pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    type Args = EditArgs;
    type Details = EditOutput;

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
        _ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        let content = fs::read_to_string(&args.path)
            .await
            .map_err(|e| {
                ToolError::execution(format!("file read {} failed: {e}", args.path.display()))
            })?;

        let match_count = content.matches(args.old_string.as_str()).count();
        match match_count {
            0 => Err(ToolError::InvalidArgs {
                msg: format!("old_string not found in {}", args.path.display()),
            }),
            1 => {
                let new_content =
                    content.replacen(args.old_string.as_str(), args.new_string.as_str(), 1);
                let bytes_written = new_content.len();
                fs::write(&args.path, new_content.as_bytes())
                    .await
                    .map_err(|e| {
                        ToolError::execution(format!(
                            "file write {} failed: {e}",
                            args.path.display()
                        ))
                    })?;
                Ok(EditOutput::new(bytes_written))
            }
            n => Err(ToolError::InvalidArgs {
                msg: format!(
                    "expected 1 match of old_string, found {n} in {}",
                    args.path.display()
                ),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use fug_types::ToolCallId;
    use tempfile::tempdir;
    use tokio::fs;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn ctx_token() -> (CancellationToken, ToolCallId) {
        (CancellationToken::new(), ToolCallId("c_edit".into()))
    }

    #[cfg(unix)]
    async fn chmod(path: &std::path::Path, mode: u32) {
        fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .await
            .expect("chmod");
    }

    #[tokio::test]
    async fn edit_single_match_replaces() {
        // arrange
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("file.txt");
        fs::write(&path, b"hello world").await.expect("seed");
        let tool = EditTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = EditArgs::new(path.clone(), "world", "rust");

        // act
        let _out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        let written = fs::read_to_string(&path).await.expect("read");
        assert_eq!("hello rust", written);
    }

    #[tokio::test]
    async fn edit_zero_match_returns_invalid_args() {
        // arrange
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("file.txt");
        fs::write(&path, b"hello world").await.expect("seed");
        let tool = EditTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = EditArgs::new(path, "missing", "x");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert
        assert!(
            matches!(result, Err(ToolError::InvalidArgs { .. })),
            "zero match → InvalidArgs. got: {result:?}"
        );
    }

    #[tokio::test]
    async fn edit_multiple_matches_returns_invalid_args() {
        // arrange — "ab" 가 2 자리.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("file.txt");
        fs::write(&path, b"ab cd ab").await.expect("seed");
        let tool = EditTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = EditArgs::new(path, "ab", "xx");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert
        assert!(
            matches!(result, Err(ToolError::InvalidArgs { .. })),
            "multiple matches → InvalidArgs. got: {result:?}"
        );
    }

    #[test]
    fn edit_args_new_carries_all_three_fields() {
        // arrange + act
        let actual = EditArgs::new("/tmp/x", "old", "new");

        // assert
        assert_eq!(PathBuf::from("/tmp/x"), actual.path);
        assert_eq!("old", actual.old_string);
        assert_eq!("new", actual.new_string);
    }

    #[test]
    fn edit_tool_metadata_returns_expected_values() {
        // arrange — Tool trait method 자리 회귀 + SCHEMA LazyLock init 자연 trigger.
        let tool = EditTool;

        // act
        let actual_name = tool.name();
        let actual_cancel_safety = tool.cancel_safety();
        let actual_schema = tool.schema();

        // assert
        assert_eq!("edit", actual_name);
        assert_eq!(CancelSafety::Unsafe, actual_cancel_safety);
        assert_eq!("edit", actual_schema.name);
        assert!(
            actual_schema.input_schema.contains("old_string"),
            "schema must declare 'old_string' field. got: {}",
            actual_schema.input_schema,
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_no_permission_read_returns_execution_error() {
        // arrange — chmod 000 file 자리 read_to_string 실패 path 자리.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("denied.txt");
        fs::write(&path, b"data").await.expect("seed");
        chmod(&path, 0o000).await;
        let tool = EditTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = EditArgs::new(path.clone(), "data", "x");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert — read_to_string 자리 EACCES 자연 → Execution error.
        assert!(
            matches!(result, Err(ToolError::Execution { .. })),
            "no-permission read → Execution error. got: {result:?}"
        );

        // cleanup — tempdir drop 자리 cleanup 가능 자리 보장.
        chmod(&path, 0o644).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_readonly_file_write_failure_returns_execution_error() {
        // arrange — chmod 444 readonly file 자리: read OK + write 실패 (1 match arm 안
        // fs::write 실패 path 자리 cover).
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("readonly.txt");
        fs::write(&path, b"hello world").await.expect("seed");
        chmod(&path, 0o444).await;
        let tool = EditTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        // 1 match (world → rust) — read OK 후 write 시점 EACCES.
        let args = EditArgs::new(path.clone(), "world", "rust");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert
        assert!(
            matches!(result, Err(ToolError::Execution { .. })),
            "readonly file write → Execution error. got: {result:?}"
        );

        // cleanup
        chmod(&path, 0o644).await;
    }

    #[test]
    fn edit_output_new_carries_byte_count() {
        // arrange + act
        let actual = EditOutput::new(7);

        // assert
        assert_eq!(7, actual.bytes_written);
    }
}
