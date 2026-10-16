//! MCP server config 데이터 구조.
//!
//! 본 모듈은 *데이터 구조 정의만* 담당한다 (FUG-62). 실 server spawn / register
//! 는 FUG-65 (chat-cli `.mcp.json` 자동 로드 흐름) 에서 합류.
//!
//! # 구조
//!
//! - [`McpConfig`] = `Stdio(McpStdioConfig)` 또는 `Http(McpHttpConfig)` 2-variant
//! - [`McpStdioConfig`] = child process spawn 정보 (command / args / env)
//! - [`McpHttpConfig`] = HTTP streamable transport 정보 (url / headers / auth).
//!   rmcp 1.7 의 SSE-only client transport 부재로 transport variant 분기 없음 —
//!   streamable HTTP 단일 경로
//! - [`McpAuth`] = `Bearer` 또는 `OAuth2(OAuth2Config)` — M1 범위는
//!   `client_credentials` grant 만
//!
//! # `#[non_exhaustive]` 정책 (FUG-60)
//!
//! 모든 외부 노출 struct / enum 에 `#[non_exhaustive]` 적용. 사용자는
//! `*::new(필수 필드)` constructor + `with_*` builder chain 으로 인스턴스 생성.
//! literal struct 표기는 컴파일러가 차단 — 새 필드 추가가 비파괴 진화.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 단일 MCP server 의 connect 설정.
///
/// FUG-65 가 `.mcp.json` 의 각 entry 를 본 enum 으로 deserialize 한 뒤
/// [`crate::mcp::McpServer::connect`] 로 합류시킨다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
#[non_exhaustive]
pub enum McpConfig {
    /// stdio transport — child process spawn 후 stdin/stdout 으로 JSON-RPC.
    Stdio(McpStdioConfig),
    /// HTTP streamable transport — remote MCP server.
    Http(McpHttpConfig),
}

/// stdio transport 의 spawn 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct McpStdioConfig {
    /// 실행 파일 path 또는 `$PATH` 안의 명령 이름.
    pub command: String,
    /// command 에 전달되는 인자 목록.
    #[serde(default)]
    pub args: Vec<String>,
    /// child 의 환경 변수 — `$PATH` 등은 fug-tools 가 추가하지 않는다 (호출자
    /// 책임). 보안 검증 (cargo / npm 명령 path injection 등) 은 application 측.
    #[serde(default)]
    pub env: HashMap<String, String>,
}

impl McpStdioConfig {
    /// 필수 필드 (`command`) 만으로 설정 생성. args / env 는 builder chain.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            env: HashMap::new(),
        }
    }

    /// args 끝에 인자 1개 추가.
    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// env 에 key/value 1쌍 추가 (기존 key 는 덮어쓰기).
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
}

/// HTTP streamable transport 설정.
///
/// rmcp 1.7 의 `transport-streamable-http-client-reqwest` feature 가 활성된 진입.
/// SSE backward-compat 는 streamable HTTP 가 transitively 처리한다 (별도 SSE-only
/// client transport 부재).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct McpHttpConfig {
    /// MCP server endpoint URL. http:// 는 local dev 만 권장, production HTTPS.
    pub url: String,
    /// 모든 request 에 부착되는 custom header.
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// 인증 설정 — `None` 이면 인증 없음.
    #[serde(default)]
    pub auth: Option<McpAuth>,
}

impl McpHttpConfig {
    /// 필수 필드 (`url`) 만으로 설정 생성. headers / auth 는 builder chain.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: HashMap::new(),
            auth: None,
        }
    }

    /// custom header 1개 추가 (기존 key 는 덮어쓰기).
    pub fn with_header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(key.into(), value.into());
        self
    }

    /// 인증 설정 지정.
    pub fn with_auth(mut self, auth: McpAuth) -> Self {
        self.auth = Some(auth);
        self
    }
}

/// HTTP MCP server 의 인증 방식.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum McpAuth {
    /// 정적 bearer token — `Authorization: Bearer <token>` header.
    Bearer { token: String },
    /// OAuth2 `client_credentials` grant — M1 범위. `authorization_code` grant
    /// (사용자 브라우저 흐름) 는 Future Work.
    OAuth2(OAuth2Config),
}

/// OAuth2 `client_credentials` grant 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OAuth2Config {
    /// token endpoint URL (e.g. `https://auth.example.com/token`).
    pub token_url: String,
    /// OAuth2 client identifier.
    pub client_id: String,
    /// OAuth2 client secret — log / error message 안 redact 는 application 책임.
    pub client_secret: String,
    /// 요청할 scope 목록 — server 가 요구하는 scope 만 포함.
    #[serde(default)]
    pub scopes: Vec<String>,
}

impl OAuth2Config {
    /// 필수 3 필드 (token_url / client_id / client_secret) 만으로 설정 생성.
    pub fn new(
        token_url: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> Self {
        Self {
            token_url: token_url.into(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            scopes: Vec::new(),
        }
    }

    /// scope 1개 추가.
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scopes.push(scope.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_config_builder_chain_compiles() {
        // Arrange + Act
        let cfg = McpStdioConfig::new("node")
            .with_arg("server.js")
            .with_arg("--port=3000")
            .with_env("PORT", "3000")
            .with_env("LOG_LEVEL", "info");

        // Assert
        assert_eq!("node", cfg.command);
        assert_eq!(vec!["server.js", "--port=3000"], cfg.args);
        assert_eq!(Some(&"3000".to_string()), cfg.env.get("PORT"));
        assert_eq!(Some(&"info".to_string()), cfg.env.get("LOG_LEVEL"));
    }

    #[test]
    fn http_config_new_has_no_auth_by_default() {
        // Arrange + Act
        let cfg = McpHttpConfig::new("https://mcp.example.com");

        // Assert
        assert_eq!("https://mcp.example.com", cfg.url);
        assert!(cfg.headers.is_empty());
        assert!(cfg.auth.is_none());
    }

    #[test]
    fn auth_bearer_static_token_serializes() {
        // Arrange
        let auth = McpAuth::Bearer {
            token: "secret-token".into(),
        };

        // Act
        let json = serde_json::to_string(&auth).expect("Bearer variant 직렬화");
        let back: McpAuth = serde_json::from_str(&json).expect("Bearer variant 역직렬화");

        // Assert
        assert!(json.contains("\"type\":\"bearer\""));
        assert!(json.contains("secret-token"));
        assert_eq!(auth, back);
    }

    #[test]
    fn oauth2_config_required_fields() {
        // Arrange + Act
        let cfg = OAuth2Config::new(
            "https://auth.example.com/token",
            "client-abc",
            "secret-xyz",
        )
        .with_scope("mcp:read")
        .with_scope("mcp:tools");

        // Assert
        assert_eq!("https://auth.example.com/token", cfg.token_url);
        assert_eq!("client-abc", cfg.client_id);
        assert_eq!("secret-xyz", cfg.client_secret);
        assert_eq!(vec!["mcp:read", "mcp:tools"], cfg.scopes);
    }
}
