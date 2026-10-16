//! `read` — 파일 읽기 Tool. `cancel_safety = Safe`.
//!
//! # 자리
//!
//! - `cancel_safety = Safe` — FS read 자체 atomic 아님, abort 시 부분 buffer 폐기
//!   자연 OK.
//! - **truncate**: content head 25KB + tail 25KB + marker (총 50KB keep).
//! - **offset / limit args** (Pi 정합) — LLM 이 큰 file 의 *원하는 부분 자리*
//!   직접 요청. 둘 다 byte 자리 (line 자리 변환 자리 application scope).
//! - **Future Work**: live streaming / large file lazy chunk (M9 후속).

use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::LazyLock;

use async_trait::async_trait;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use fug_kernel::{Tool, ToolExecCtx};
use fug_types::{CancelSafety, ToolError, ToolSchema};

use crate::truncate::truncate_head_tail;

const CONTENT_HEAD_BYTES: usize = 25 * 1024;
const CONTENT_TAIL_BYTES: usize = 25 * 1024;

pub const NAME: &str = "read";
const TOOL_DESCRIPTION: &str =
    "Read a file from the filesystem. Optional `offset` and `limit` (both in bytes).";

static SCHEMA: LazyLock<ToolSchema> = LazyLock::new(|| ToolSchema {
    name: NAME.into(),
    description: TOOL_DESCRIPTION.into(),
    input_schema: serde_json::to_string(&schema_for!(ReadArgs))
        .expect("ReadArgs schema must serialize"),
});

/// `read` Tool 의 LLM wire args.
///
/// `#[non_exhaustive]` — *field 추가 비파괴 진화* (Future Work — line-mode 자리
/// 자연 추가 자리). 외부 사용자 자리 [`ReadArgs::new`] (필수 path) +
/// [`Self::with_offset`] / [`Self::with_limit`] (optional) builder 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReadArgs {
    /// Absolute file path.
    pub path: PathBuf,
    /// Byte offset to start reading. Default `0`.
    #[serde(default)]
    pub offset: Option<u64>,
    /// Maximum bytes to read. Default reads to end of file.
    #[serde(default)]
    pub limit: Option<usize>,
}

impl ReadArgs {
    /// 필수 field (`path`) 만 받는 constructor. `offset` / `limit` 자리
    /// [`Self::with_offset`] / [`Self::with_limit`] 자연.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset: None,
            limit: None,
        }
    }

    /// `offset` 자리 set + self 반환 (builder 패턴).
    #[must_use]
    pub fn with_offset(mut self, offset: u64) -> Self {
        self.offset = Some(offset);
        self
    }

    /// `limit` 자리 set + self 반환 (builder 패턴).
    #[must_use]
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// `read` Tool 의 LLM wire output.
///
/// `#[non_exhaustive]` — 외부 사용자 자리 [`ReadOutput::new`] 통과 자연.
#[derive(Debug, Clone, JsonSchema, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReadOutput {
    /// Truncated content (head 25KB + tail 25KB + marker if exceeded).
    pub content: String,
    /// Raw byte count read from file (pre-truncate).
    pub bytes_read: usize,
}

impl ReadOutput {
    /// 2 필수 field constructor.
    pub fn new(content: impl Into<String>, bytes_read: usize) -> Self {
        Self {
            content: content.into(),
            bytes_read,
        }
    }
}

/// `read` Tool — `tokio::fs::File::open` + `seek(offset)` + `take(limit)`.
#[derive(Default)]
pub struct ReadTool;

#[async_trait]
impl Tool for ReadTool {
    type Args = ReadArgs;
    type Details = ReadOutput;

    fn name(&self) -> &str {
        NAME
    }

    fn schema(&self) -> ToolSchema {
        SCHEMA.clone()
    }

    fn cancel_safety(&self) -> CancelSafety {
        CancelSafety::Safe
    }

    async fn execute(
        &self,
        args: Self::Args,
        _ctx: &ToolExecCtx<'_>,
    ) -> Result<Self::Details, ToolError> {
        let mut file = File::open(&args.path).await.map_err(|e| {
            ToolError::execution(format!("file open {} failed: {e}", args.path.display()))
        })?;

        if let Some(offset) = args.offset {
            file.seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| ToolError::execution(format!("file seek to {offset} failed: {e}")))?;
        }

        let mut buf = Vec::new();
        match args.limit {
            Some(limit) => {
                file.take(limit as u64)
                    .read_to_end(&mut buf)
                    .await
                    .map_err(|e| {
                        ToolError::execution(format!("file read (limit {limit}) failed: {e}"))
                    })?;
            }
            None => {
                file.read_to_end(&mut buf)
                    .await
                    .map_err(|e| ToolError::execution(format!("file read failed: {e}")))?;
            }
        }

        let bytes_read = buf.len();
        let content = truncate_head_tail(
            &String::from_utf8_lossy(&buf),
            CONTENT_HEAD_BYTES,
            CONTENT_TAIL_BYTES,
        );

        Ok(ReadOutput::new(content, bytes_read))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use fug_types::ToolCallId;
    use tempfile::NamedTempFile;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn ctx_token() -> (CancellationToken, ToolCallId) {
        (CancellationToken::new(), ToolCallId("c_read".into()))
    }

    #[tokio::test]
    async fn read_existing_file_returns_content() {
        // arrange
        let mut tmp = NamedTempFile::new().expect("tempfile");
        write!(tmp, "hello world").expect("write");
        let tool = ReadTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = ReadArgs::new(tmp.path());

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!("hello world", out.content);
        assert_eq!(11, out.bytes_read);
    }

    #[tokio::test]
    async fn read_missing_file_returns_execution_error() {
        // arrange
        let tool = ReadTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = ReadArgs::new("/nonexistent/path/that/should/not/exist");

        // act
        let result = tool.execute(args, &ctx).await;

        // assert
        assert!(
            matches!(result, Err(ToolError::Execution { .. })),
            "missing file → Execution error. got: {result:?}"
        );
    }

    #[tokio::test]
    async fn read_with_offset_and_limit_returns_partial() {
        // arrange — 100B file, offset=10, limit=20 → 20B substring.
        let mut tmp = NamedTempFile::new().expect("tempfile");
        let content = "0123456789".repeat(10); // 100 bytes
        tmp.write_all(content.as_bytes()).expect("write");
        let tool = ReadTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = ReadArgs::new(tmp.path()).with_offset(10).with_limit(20);

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert — bytes 10..30 = "01234567890123456789"
        assert_eq!(20, out.bytes_read);
        assert_eq!("01234567890123456789", out.content);
    }

    #[tokio::test]
    async fn read_large_file_truncated_with_marker() {
        // arrange — 100KB file. head 25KB + tail 25KB + marker.
        let mut tmp = NamedTempFile::new().expect("tempfile");
        let content = "x".repeat(100 * 1024);
        tmp.write_all(content.as_bytes()).expect("write");
        let tool = ReadTool;
        let (cancel, call_id) = ctx_token();
        let ctx = ToolExecCtx::new(&cancel, &call_id);
        let args = ReadArgs::new(tmp.path());

        // act
        let out = tool.execute(args, &ctx).await.expect("execute Ok");

        // assert
        assert_eq!(100 * 1024, out.bytes_read);
        assert!(out.content.contains("bytes omitted"));
        assert!(
            out.content.len() < 55 * 1024,
            "truncated content must be < ~55KB. got len: {}",
            out.content.len(),
        );
    }

    #[test]
    fn read_args_new_initializes_optional_fields_to_none() {
        // arrange + act
        let actual = ReadArgs::new("/tmp/x");

        // assert
        assert_eq!(PathBuf::from("/tmp/x"), actual.path);
        assert_eq!(None, actual.offset);
        assert_eq!(None, actual.limit);
    }

    #[test]
    fn read_args_builder_with_offset_and_limit_sets_fields() {
        // arrange + act — builder chain.
        let actual = ReadArgs::new("/tmp/x").with_offset(10).with_limit(20);

        // assert
        assert_eq!(Some(10), actual.offset);
        assert_eq!(Some(20), actual.limit);
    }

    #[test]
    fn read_output_new_carries_both_fields() {
        // arrange + act
        let actual = ReadOutput::new("hello", 5);

        // assert
        assert_eq!("hello", actual.content);
        assert_eq!(5, actual.bytes_read);
    }

    #[test]
    fn read_tool_metadata_returns_expected_values() {
        // arrange — Tool trait method 자리 회귀 + SCHEMA LazyLock init 자연 trigger.
        let tool = ReadTool;

        // act
        let actual_name = tool.name();
        let actual_cancel_safety = tool.cancel_safety();
        let actual_schema = tool.schema();

        // assert
        assert_eq!("read", actual_name);
        assert_eq!(CancelSafety::Safe, actual_cancel_safety);
        assert_eq!("read", actual_schema.name);
        assert!(
            actual_schema.input_schema.contains("path"),
            "schema must declare 'path' field. got: {}",
            actual_schema.input_schema,
        );
    }
}
