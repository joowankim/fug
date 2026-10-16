//! `write` — 파일 쓰기 Tool. overwrite 정책 + `cancel_safety = Unsafe`.
//!
//! # 자리
//!
//! - `cancel_safety = Unsafe` — write 진행 중 abort 시 partial file 가능.
//! - **overwrite 항상** — Pi 정합. no-overwrite 옵션 Future Work (M6).
//! - **atomic write 자리** (tempfile + rename) — Future Work.

use std::path::PathBuf;
use std::sync::LazyLock;

use async_trait::async_trait;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use tokio::fs;

use fug_kernel::{Tool, ToolExecCtx};
use fug_types::{CancelSafety, ToolError, ToolSchema};

pub const NAME: &str = "write";
const TOOL_DESCRIPTION: &str =
    "Write content to a file. Overwrites if the file exists; creates if missing.";

static SCHEMA: LazyLock<ToolSchema> = LazyLock::new(|| ToolSchema {
    name: NAME.into(),
    description: TOOL_DESCRIPTION.into(),
    input_schema: serde_json::to_string(&schema_for!(WriteArgs))
        .expect("WriteArgs schema must serialize"),
});

/// `write` Tool 의 LLM wire args.
///
/// `#[non_exhaustive]` — *field 추가 비파괴 진화* (Future Work — `overwrite: bool`
/// 자리 자연 추가 자리). 외부 사용자 자리 [`WriteArgs::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct WriteArgs {
    /// Absolute file path.
    pub path: PathBuf,
    /// File content (UTF-8 string).
    pub content: String,
}

impl WriteArgs {
    /// 2 필수 field constructor.
    pub fn new(path: impl Into<PathBuf>, content: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            content: content.into(),
        }
    }
}

/// `write` Tool 의 LLM wire output.
///
/// `#[non_exhaustive]` — 외부 사용자 자리 [`WriteOutput::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct WriteOutput {
    pub bytes_written: usize,
}

impl WriteOutput {
    /// 1 필수 field constructor.
    pub fn new(bytes_written: usize) -> Self {
        Self { bytes_written }
    }
}

/// `write` Tool — `tokio::fs::write` overwrite.
#[derive(Default)]
pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    type Args = WriteArgs;
    type Details = WriteOutput;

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
        let bytes_written = args.content.len();
        fs::write(&args.path, args.content.as_bytes())
            .await
            .map_err(|e| {
                ToolError::execution(format!("file write {} failed: {e}", args.path.display()))
            })?;
        Ok(WriteOutput::new(bytes_written))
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
        (CancellationToken::new(), ToolCallId("c_write".into()))
    }

    #[tokio::test]
    async fn write_new_file_creates_with_content() {
        // arrange
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("new.txt");
        let tool = WriteTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = WriteArgs::new(path.clone(), "hello");

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!(5, out.bytes_written);
        let written = fs::read_to_string(&path).await.expect("read");
        assert_eq!("hello", written);
    }

    #[tokio::test]
    async fn write_existing_file_overwrites() {
        // arrange — 기존 파일 + write.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("existing.txt");
        fs::write(&path, b"original").await.expect("seed");
        let tool = WriteTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = WriteArgs::new(path.clone(), "replaced");

        // act
        let _out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert — overwrite 정합.
        let written = fs::read_to_string(&path).await.expect("read");
        assert_eq!("replaced", written);
    }

    #[tokio::test]
    async fn write_returns_byte_count_matching_content_len() {
        // arrange
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("count.txt");
        let tool = WriteTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = WriteArgs::new(path, "한글"); // 2 char × 3 byte = 6 bytes UTF-8

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!(6, out.bytes_written);
    }

    #[test]
    fn write_args_new_carries_both_fields() {
        // arrange + act
        let actual = WriteArgs::new("/tmp/x", "hi");

        // assert
        assert_eq!(PathBuf::from("/tmp/x"), actual.path);
        assert_eq!("hi", actual.content);
    }

    #[test]
    fn write_tool_metadata_returns_expected_values() {
        // arrange — Tool trait method 자리 회귀 + SCHEMA LazyLock init 자연 trigger.
        let tool = WriteTool;

        // act
        let actual_name = tool.name();
        let actual_cancel_safety = tool.cancel_safety();
        let actual_schema = tool.schema();

        // assert
        assert_eq!("write", actual_name);
        assert_eq!(CancelSafety::Unsafe, actual_cancel_safety);
        assert_eq!("write", actual_schema.name);
        assert!(
            actual_schema.input_schema.contains("path"),
            "schema must declare 'path' field. got: {}",
            actual_schema.input_schema,
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_no_permission_directory_returns_execution_error() {
        // arrange — readonly directory (chmod 000) + write attempt 자리.
        let dir = tempdir().expect("tempdir");
        let readonly = dir.path().join("readonly");
        fs::create_dir(&readonly).await.expect("mkdir");
        fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o000))
            .await
            .expect("chmod 000");
        let tool = WriteTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = WriteArgs::new(readonly.join("denied.txt"), "x");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert — fs::write 자리 EACCES 자연 → Execution error.
        assert!(
            matches!(result, Err(ToolError::Execution { .. })),
            "no-permission directory write → Execution error. got: {result:?}"
        );

        // cleanup — chmod 0700 자리 tempdir drop 자리 자연 cleanup 가능.
        fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o700))
            .await
            .expect("chmod 0700");
    }

    #[test]
    fn write_output_new_carries_byte_count() {
        // arrange + act
        let actual = WriteOutput::new(42);

        // assert
        assert_eq!(42, actual.bytes_written);
    }
}
