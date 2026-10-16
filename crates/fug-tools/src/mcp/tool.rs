//! MCP server 의 tool 한 개를 fug-kernel [`ErasedTool`] 로 어댑팅.
//!
//! [`ErasedTool`] 을 *직접* 구현하는 곳은 *외부 API 호환 도구* (kernel `tool.rs`
//! doc comment 정합) — MCP tool 은 schema 가 *런타임* 에 결정되므로
//! [`Tool`](fug_kernel::Tool) 의 compile-time `type Args` / `type Details`
//! associated type 이 부적합.
//!
//! # cancel 처리
//!
//! `tokio::select!` 로 `peer.call_tool` future 와 `ctx.cancel.cancelled()` 를
//! race. cancel 발화 시 `ToolError::Cancelled` 반환. cancelled 통보 (MCP server
//! 측 `notify_cancelled`) 는 *M1 무처리* — 외부 서버 동작이 불투명, kernel C4
//! grace deadline 이 우선 (D5 = Unsafe 정합).
//!
//! # content 변환 (M6)
//!
//! `CallToolResult.content: Vec<Content>` → `serde_json::Value`:
//!
//! - 단일 `Text { text }` → `Value::String(text)` — 가장 자연스러운 LLM 입력
//! - 다중 → `Value::Array(...)` — 각 element 를 variant 별로 stringify
//! - `Image` → `"[image: <bytes> bytes base64, mime=<mime>]"` placeholder
//! - `Resource` / `ResourceLink` → URI 또는 inline text marker
//! - `Audio` → `"[audio: <bytes> bytes base64, mime=<mime>]"` placeholder
//!
//! rich format (base64 image inline / structured resource view) 은 Future Work —
//! application 의 output transform 단계에서 합류.

use async_trait::async_trait;
use fug_kernel::{ErasedTool, ToolExecCtx};
use fug_types::{CancelSafety, ToolError, ToolSchema};
use rmcp::Peer;
use rmcp::model::{CallToolRequestParams, CallToolResult, Content, RawContent, Tool as RmcpTool};
use rmcp::service::RoleClient;
use serde_json::Value;

/// 단일 MCP tool 의 fug-kernel adapter.
///
/// MCP server 의 connect 시점 (`McpServer::connect`) 에 server-side
/// `tools/list` 응답을 받아 각 tool 마다 1 개씩 생성한다. registry 등록은
/// application 책임 (FUG-65).
///
/// `Clone` derive (FUG-65) — application 측 등록 자리에서 `McpServer::tools()`
/// 의 `Arc<McpTool>` 캐시 안에서 *값 복제* + `Box::new` + `register_erased`
/// 진입 자리. `Peer<R>` 가 rmcp 의 cheap clone (내부 Arc), `ToolSchema` /
/// `CancelSafety` 도 Clone 보유 — 본 derive 가 invariant 무손.
#[derive(Clone)]
#[non_exhaustive]
pub struct McpTool {
    peer: Peer<RoleClient>,
    name: String,
    schema: ToolSchema,
    cancel_safety: CancelSafety,
}

impl McpTool {
    /// rmcp `Tool` 응답 + peer 로부터 adapter 생성. D4 정합 — `input_schema` 는
    /// `serde_json::to_string` 직렬화, `description` 은 `unwrap_or_default`.
    /// `cancel_safety` 는 [`CancelSafety::Unsafe`] (D5).
    pub fn from_rmcp(peer: Peer<RoleClient>, raw: &RmcpTool) -> Self {
        let input_schema = serde_json::to_string(raw.input_schema.as_ref())
            .unwrap_or_else(|_| "{}".to_string());
        let schema = ToolSchema {
            name: raw.name.to_string(),
            description: raw
                .description
                .as_ref()
                .map(|d| d.to_string())
                .unwrap_or_default(),
            input_schema,
        };
        Self {
            peer,
            name: raw.name.to_string(),
            schema,
            cancel_safety: CancelSafety::Unsafe,
        }
    }

    /// tool 이름 getter — `ErasedTool::name` 과 같은 값 (테스트 헬퍼).
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[async_trait]
impl ErasedTool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn schema(&self) -> ToolSchema {
        self.schema.clone()
    }

    fn cancel_safety(&self) -> CancelSafety {
        self.cancel_safety
    }

    fn validate_args(&self, raw: &str) -> Result<Value, ToolError> {
        // MCP server 측이 schema 검증을 담당한다 (M1 시나리오 c) — 본 함수는
        // JSON parse + Value round-trip 만 수행. 빈 문자열은 default 빈 object
        // 로 normalize — LLM 이 인자 0 인 도구를 호출할 때 자연스러운 진입.
        if raw.trim().is_empty() {
            return Ok(Value::Object(serde_json::Map::new()));
        }
        serde_json::from_str(raw).map_err(|err| ToolError::InvalidArgs {
            msg: format!("MCP tool '{}': {err}", self.name),
        })
    }

    async fn execute_erased_value(
        &self,
        args: Value,
        ctx: &ToolExecCtx<'_>,
    ) -> Result<Value, ToolError> {
        let arguments = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            other => {
                return Err(ToolError::InvalidArgs {
                    msg: format!(
                        "MCP tool '{}' expects JSON object args, got {}",
                        self.name,
                        type_label(&other)
                    ),
                });
            }
        };

        let mut params = CallToolRequestParams::new(self.name.clone());
        if let Some(args) = arguments {
            params = params.with_arguments(args);
        }

        let call = self.peer.call_tool(params);
        let cancel = ctx.cancel.cancelled();

        tokio::pin!(call);
        tokio::pin!(cancel);

        let result = tokio::select! {
            res = &mut call => res,
            _ = &mut cancel => return Err(ToolError::Cancelled),
        };

        let call_result = result.map_err(|err| {
            ToolError::execution(format!("MCP tool '{}' call_tool: {err}", self.name))
        })?;

        convert_call_result(&self.name, call_result)
    }
}

fn convert_call_result(tool_name: &str, result: CallToolResult) -> Result<Value, ToolError> {
    if matches!(result.is_error, Some(true)) {
        let text = stringify_contents(&result.content);
        return Err(ToolError::execution(format!(
            "MCP tool '{tool_name}' is_error=true: {text}"
        )));
    }

    if let Some(structured) = result.structured_content {
        return Ok(structured);
    }

    Ok(match result.content.as_slice() {
        [] => Value::Null,
        [single] => content_to_value(single),
        many => Value::Array(many.iter().map(content_to_value).collect()),
    })
}

fn content_to_value(content: &Content) -> Value {
    match &content.raw {
        RawContent::Text(text) => Value::String(text.text.clone()),
        RawContent::Image(image) => Value::String(format!(
            "[image: {} bytes base64, mime={}]",
            image.data.len(),
            image.mime_type
        )),
        RawContent::Audio(audio) => Value::String(format!(
            "[audio: {} bytes base64, mime={}]",
            audio.data.len(),
            audio.mime_type
        )),
        RawContent::Resource(resource) => Value::String(format!(
            "[embedded resource: {:?}]",
            resource.resource
        )),
        RawContent::ResourceLink(link) => Value::String(format!("[resource link: {}]", link.uri)),
    }
}

fn stringify_contents(contents: &[Content]) -> String {
    contents
        .iter()
        .map(|c| match content_to_value(c) {
            Value::String(s) => s,
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn type_label(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{
        Annotated, RawAudioContent, RawEmbeddedResource, RawImageContent, RawResource,
        ResourceContents,
    };

    /// `Peer<RoleClient>` 의 생성자가 `pub(crate)` 이라 외부 crate 의 unit test
    /// 에서 직접 만들 수 없다. peer-의존 path (schema / cancel_safety /
    /// from_rmcp / execute_erased_value) 는 `tests/mcp_stdio_integration.rs`
    /// 안 in-process stub server 위에서 검증한다. 본 모듈은 *peer-free pure
    /// function* (`convert_call_result` / `content_to_value` / `type_label`)
    /// 만 단위로 회귀한다.
    fn text_content(text: &str) -> Content {
        Annotated::new(RawContent::text(text.to_string()), None)
    }

    fn image_content(data: &str, mime: &str) -> Content {
        Annotated::new(
            RawContent::Image(RawImageContent {
                data: data.into(),
                mime_type: mime.into(),
                meta: None,
            }),
            None,
        )
    }

    fn audio_content(data: &str, mime: &str) -> Content {
        Annotated::new(
            RawContent::Audio(RawAudioContent {
                data: data.into(),
                mime_type: mime.into(),
            }),
            None,
        )
    }

    fn embedded_resource(uri: &str, text: &str) -> Content {
        Annotated::new(
            RawContent::Resource(RawEmbeddedResource {
                meta: None,
                resource: ResourceContents::TextResourceContents {
                    uri: uri.into(),
                    mime_type: Some("text".into()),
                    text: text.into(),
                    meta: None,
                },
            }),
            None,
        )
    }

    fn resource_link(uri: &str, name: &str) -> Content {
        Annotated::new(
            RawContent::ResourceLink(RawResource {
                uri: uri.into(),
                name: name.into(),
                title: None,
                description: None,
                mime_type: None,
                size: None,
                icons: None,
                meta: None,
            }),
            None,
        )
    }

    #[test]
    fn mcp_tool_text_content_serializes_to_string_value() {
        // Arrange
        let result = CallToolResult::success(vec![text_content("hi")]);

        // Act
        let value = convert_call_result("echo", result).expect("ok");

        // Assert
        assert_eq!(Value::String("hi".into()), value);
    }

    #[test]
    fn mcp_tool_multi_content_serializes_to_array_value() {
        // Arrange
        let result = CallToolResult::success(vec![text_content("a"), text_content("b")]);

        // Act
        let value = convert_call_result("echo", result).expect("ok");

        // Assert
        assert_eq!(
            Value::Array(vec![Value::String("a".into()), Value::String("b".into())]),
            value,
        );
    }

    #[test]
    fn mcp_tool_is_error_true_maps_to_execution_error() {
        // Arrange
        let result = CallToolResult::error(vec![text_content("boom")]);

        // Act
        let err = convert_call_result("explode", result).expect_err("is_error path");

        // Assert
        assert!(matches!(err, ToolError::Execution { ref msg } if msg.contains("explode") && msg.contains("boom")));
    }

    #[test]
    fn mcp_tool_empty_content_serializes_to_null() {
        // Arrange
        let result = CallToolResult::success(vec![]);

        // Act
        let value = convert_call_result("noop", result).expect("ok");

        // Assert
        assert_eq!(Value::Null, value);
    }

    #[test]
    fn mcp_tool_image_content_serializes_to_placeholder_string() {
        // Arrange
        let result = CallToolResult::success(vec![image_content("abcd", "image/png")]);

        // Act
        let value = convert_call_result("screenshot", result).expect("ok");

        // Assert — base64 length 4, mime=image/png 포함.
        let Value::String(s) = value else {
            panic!("expected string");
        };
        assert!(s.contains("image:"));
        assert!(s.contains("4 bytes"));
        assert!(s.contains("image/png"));
    }

    #[test]
    fn mcp_tool_audio_content_serializes_to_placeholder_string() {
        // Arrange
        let result = CallToolResult::success(vec![audio_content("aabbcc", "audio/mp3")]);

        // Act
        let value = convert_call_result("record", result).expect("ok");

        // Assert
        let Value::String(s) = value else {
            panic!("expected string");
        };
        assert!(s.contains("audio:"));
        assert!(s.contains("audio/mp3"));
    }

    #[test]
    fn mcp_tool_embedded_resource_serializes_to_marker_string() {
        // Arrange
        let result =
            CallToolResult::success(vec![embedded_resource("file:///etc/hosts", "127.0.0.1 ...")]);

        // Act
        let value = convert_call_result("fetch_resource", result).expect("ok");

        // Assert
        let Value::String(s) = value else {
            panic!("expected string");
        };
        assert!(s.contains("embedded resource"));
        assert!(s.contains("127.0.0.1"));
    }

    #[test]
    fn mcp_tool_resource_link_serializes_to_uri_marker() {
        // Arrange
        let result = CallToolResult::success(vec![resource_link(
            "file:///workspace/README.md",
            "project README",
        )]);

        // Act
        let value = convert_call_result("link", result).expect("ok");

        // Assert
        let Value::String(s) = value else {
            panic!("expected string");
        };
        assert_eq!("[resource link: file:///workspace/README.md]", s);
    }

    #[test]
    fn mcp_tool_structured_content_bypasses_text_conversion() {
        // Arrange — server 가 `structured_content` 를 직접 응답.
        let mut result = CallToolResult::success(vec![text_content("fallback")]);
        result.structured_content = Some(serde_json::json!({"answer": 42}));

        // Act
        let value = convert_call_result("structured", result).expect("ok");

        // Assert — structured_content 가 우선, content 는 무시.
        assert_eq!(serde_json::json!({"answer": 42}), value);
    }

    #[test]
    fn type_label_returns_correct_label_for_each_variant() {
        // Arrange + Act + Assert
        assert_eq!("null", type_label(&Value::Null));
        assert_eq!("boolean", type_label(&Value::Bool(true)));
        assert_eq!("number", type_label(&Value::from(42)));
        assert_eq!("string", type_label(&Value::from("x")));
        assert_eq!("array", type_label(&Value::Array(vec![])));
        assert_eq!(
            "object",
            type_label(&Value::Object(serde_json::Map::new())),
        );
    }
}
