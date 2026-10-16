//! MCP server config 발견 + 병렬 spawn + register — chat·task 공유 orchestration
//! 자리 (FUG-69 추출 → FUG-142 로 `fug-app-mcp` crate 를 본 모듈로 흡수).
//!
//! **자리 경계** — `mcp` 는 두 자리로 나뉜다:
//! - **adapter** ([`fug_tools::mcp`], FUG-62) — config 데이터 구조 +
//!   `McpServer::connect` + `ErasedTool` 직접 구현 `McpTool`. *프로토콜* 자리.
//! - **application orchestration** (이 모듈) — 그 adapter 위에 *이 앱의 정책*
//!   (`.mcp.json` 발견 경로 + 병렬 spawn + ToolRegistry 등록 + shutdown) 을 얹는다.
//!   순수 adapter 가 앱 config 관례·라이프사이클을 모르게 하려 fug-tools 밖에 둔다.
//!
//! **scope = config + lifecycle + register**. registry-specific 자리 = generic over
//! [`fug_loop::RegisterErased`] — chat (`ChatToolRegistry`) / task (`TaskToolRegistry`)
//! 두 자리 동일 helper 호출.
//!
//! 자리 분리:
//! - **parser** (`parse_mcp_servers_json`) — 순수 함수. `serde_json::Value`
//!   분기 — `mcpServers` 안 각 entry 의 `type` 키 (부재 시 default `"stdio"`,
//!   Claude Code 호환) → `McpConfig::{Stdio, Http}` 변환.
//! - **discovery** (`load_mcp_configs` / `load_mcp_configs_from`) — project
//!   (cwd `.mcp.json`) + global (`dirs::config_local_dir()/fug/mcp.json`) 두
//!   source 합성. 충돌 시 project override + warning collect.
//! - **register** ([`register_mcp_tools`] / [`register_mcp_server_tools`]) —
//!   generic over `R: RegisterErased`. 병렬 spawn (JoinSet) + duplicate name
//!   충돌 시 그 tool 만 skip + warning collect.
//! - **shutdown** ([`shutdown_mcp_servers`]) — registry 무관. 병렬 graceful
//!   shutdown.
//!
//! discovery 위치 (FUG-65 D1 결정):
//! - **project** — cwd `.mcp.json`. Claude Code / Cursor 동일 자리.
//! - **global** — `dirs::config_local_dir()/fug/mcp.json`. OS 별:
//!   - macOS: `~/Library/Application Support/fug/mcp.json`
//!   - Linux: `~/.config/fug/mcp.json`
//!   - Windows: `%APPDATA%\fug\mcp.json`
//! - 충돌 시 project entry 가 global override + 알림 warning collect.
//! - CLI flag `--mcp-config <PATH>` 는 Future Work.
//!
//! JSON 형식 (Claude Code 호환):
//! ```json
//! {
//!   "mcpServers": {
//!     "filesystem": {
//!       "command": "npx",
//!       "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path"]
//!     },
//!     "github": {
//!       "type": "http",
//!       "url": "https://api.example.com/mcp",
//!       "headers": { "Authorization": "Bearer ..." }
//!     }
//!   }
//! }
//! ```
//!
//! Partial failure 정책 (FUG-65 D2 — FUG-54 skill discovery 정합): 잘못된 entry
//! 1개가 다른 entry 진입을 막지 않는다. 각 entry 의 parse 실패 / 알 수 없는
//! `type` 값 / 필수 필드 부재 는 warning collect + 그 entry skip + 나머지 정상.

use std::path::Path;
use std::sync::Arc;

use fug_loop::RegisterErased;
use fug_tools::mcp::{McpAuth, McpConfig, McpHttpConfig, McpServer, McpStdioConfig, McpTool};
use serde_json::Value;
use tokio::task::JoinSet;

/// project + global 두 source 의 MCP server config 발견 + 합성.
///
/// 반환 = `(server name + McpConfig 묶음, warning 문자열)`. `Result` 부재 —
/// partial failure 가 정상 흐름 (FUG-54 skill discovery `SkillIndex.warnings`
/// 정합).
///
/// project source = `std::env::current_dir()/.mcp.json`. cwd 산출 실패 시 project
/// skip + silent.
///
/// global source = `dirs::config_local_dir()/fug/mcp.json`. `dirs` 가 `None`
/// (지원 안 함 OS) 시 global skip + silent.
pub(crate) fn load_mcp_configs() -> (Vec<(String, McpConfig)>, Vec<String>) {
    let project = std::env::current_dir().ok().map(|p| p.join(".mcp.json"));
    let global = dirs::config_local_dir().map(|p| p.join("fug").join("mcp.json"));
    load_mcp_configs_from(project.as_deref(), global.as_deref())
}

/// project + global path 를 *인자로 받는* pure helper — test 진입점.
///
/// 합성 순서 = global 먼저 load → project 가 override (동일 name 충돌 시 *알림
/// warning* + project 가 우선). project 만 / global 만 / 둘 다 부재 모두 정상.
pub(crate) fn load_mcp_configs_from(
    project: Option<&Path>,
    global: Option<&Path>,
) -> (Vec<(String, McpConfig)>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut entries: Vec<(String, McpConfig)> = load_one_file(global, &mut warnings);
    let project_entries = load_one_file(project, &mut warnings);
    for (name, config) in project_entries {
        if let Some(pos) = entries.iter().position(|(n, _)| n == &name) {
            warnings.push(format!("mcp config: project override global (name: {name})"));
            entries[pos] = (name, config);
        } else {
            entries.push((name, config));
        }
    }
    (entries, warnings)
}

/// 한 path 의 `.mcp.json` 을 읽어 entry 묶음 반환. 파일 부재 = 빈 entry + 빈
/// warning. 읽기 실패 / parse 실패 = warning collect + 빈 entry.
///
/// `read_to_string` 의 `NotFound` 결과로 부재 분기 — `path.exists()` 사전 검사
/// 회피 (TOCTOU race + 불필요 stat).
fn load_one_file(path: Option<&Path>, warnings: &mut Vec<String>) -> Vec<(String, McpConfig)> {
    let Some(path) = path else { return Vec::new() };
    match std::fs::read_to_string(path) {
        Ok(content) => {
            let (entries, parse_warnings) = parse_mcp_servers_json(&content);
            for w in parse_warnings {
                warnings.push(format!("{}: {w}", path.display()));
            }
            entries
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            warnings.push(format!("{}: read fail: {e}", path.display()));
            Vec::new()
        }
    }
}

/// `mcpServers` top-level key 아래 각 server entry 를 `McpConfig` 로 변환.
///
/// 잘못된 entry (`type` 알 수 없음 / 필수 필드 누락 / JSON 자체 실패) 는 warning
/// collect + 그 entry skip. 다른 entry 는 정상 진입.
///
/// `type` 키 부재 = default `stdio` (Claude Code 호환).
pub(crate) fn parse_mcp_servers_json(json: &str) -> (Vec<(String, McpConfig)>, Vec<String>) {
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    let parsed: Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("json parse: {e}"));
            return (entries, warnings);
        }
    };
    let Some(servers) = parsed.get("mcpServers").and_then(|v| v.as_object()) else {
        warnings.push("top-level `mcpServers` object 부재".to_string());
        return (entries, warnings);
    };
    for (name, entry) in servers {
        match parse_one_entry(entry) {
            Ok(config) => entries.push((name.clone(), config)),
            Err(msg) => warnings.push(format!("{name}: {msg}")),
        }
    }
    (entries, warnings)
}

/// 한 entry 의 `type` 키 분기 — `stdio` (default) / `http` / 알 수 없음.
fn parse_one_entry(entry: &Value) -> Result<McpConfig, String> {
    let kind = entry.get("type").and_then(|v| v.as_str()).unwrap_or("stdio");
    match kind {
        "stdio" => parse_stdio(entry),
        "http" => parse_http(entry),
        other => Err(format!("unknown type: {other}")),
    }
}

/// stdio entry — `command` 필수, `args` / `env` 선택.
fn parse_stdio(entry: &Value) -> Result<McpConfig, String> {
    let command = entry
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "stdio entry: `command` 필수 누락".to_string())?;
    let mut config = McpStdioConfig::new(command);
    if let Some(args) = entry.get("args").and_then(|v| v.as_array()) {
        for arg in args {
            if let Some(s) = arg.as_str() {
                config = config.with_arg(s);
            }
        }
    }
    if let Some(env) = entry.get("env").and_then(|v| v.as_object()) {
        for (k, v) in env {
            if let Some(s) = v.as_str() {
                config = config.with_env(k, s);
            }
        }
    }
    Ok(McpConfig::Stdio(config))
}

/// http entry — `url` 필수, `headers` 선택. `Authorization: Bearer ...` header
/// 는 자동으로 `McpAuth::Bearer` 변환 (Claude Code 패턴 정합).
fn parse_http(entry: &Value) -> Result<McpConfig, String> {
    let url = entry
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "http entry: `url` 필수 누락".to_string())?;
    let mut config = McpHttpConfig::new(url);
    let mut bearer_token: Option<String> = None;
    if let Some(headers) = entry.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in headers {
            let Some(s) = v.as_str() else { continue };
            if k.eq_ignore_ascii_case("Authorization") {
                if let Some(token) = s.strip_prefix("Bearer ") {
                    bearer_token = Some(token.to_string());
                    continue;
                }
            }
            config = config.with_header(k, s);
        }
    }
    if let Some(token) = bearer_token {
        config = config.with_auth(McpAuth::Bearer { token });
    }
    Ok(McpConfig::Http(config))
}

/// MCP server config 묶음을 *병렬* spawn + handshake → 성공 server 의 tool 을
/// `R: RegisterErased` (chat-cli `ChatToolRegistry` / task-cli `TaskToolRegistry`)
/// 에 등록.
///
/// 반환 = `(생존 server handle, 실패 / 중복 warning)`. `Result` 부재 — partial
/// failure 가 정상 흐름. server N 개 중 K 개 spawn 실패 → 나머지 (N-K) 개
/// 정상 등록 + 실패 K 개의 warning collect. App 시작 자체는 정상 진입 — 모든
/// server 실패 시 builtin 4 tool 만으로 동작 (LLM 입장에서 자연 fallback).
///
/// duplicate tool name 충돌 (두 server 가 같은 tool name export) 시 둘째 등록
/// 시 `DuplicateName` 분기 → warning + 그 tool 만 skip + 다른 tool 정상.
///
/// `tokio::task::JoinSet` 활용 — App 시작 latency = max(handshake) 보장 (FUG-65
/// D3 — 병렬 spawn 결정).
pub async fn register_mcp_tools<R>(
    registry: &mut R,
    configs: Vec<(String, McpConfig)>,
) -> (Vec<Arc<McpServer>>, Vec<String>)
where
    R: RegisterErased,
{
    let mut set: JoinSet<(String, Result<Arc<McpServer>, _>)> = JoinSet::new();
    for (name, config) in configs {
        set.spawn(async move { (name, McpServer::connect(config).await) });
    }
    let mut servers = Vec::new();
    let mut warnings = Vec::new();
    while let Some(join) = set.join_next().await {
        let (name, result) = join.expect("MCP connect task panic — invariant");
        match result {
            Ok(server) => {
                warnings.extend(register_mcp_server_tools(registry, &name, &server));
                servers.push(server);
            }
            Err(e) => warnings.push(format!("mcp server {name} spawn skip: {e}")),
        }
    }
    (servers, warnings)
}

/// 한 server 의 export tool 묶음을 registry 에 등록 — duplicate name 충돌 시 그
/// tool 만 skip + 그 충돌 warning 만 반환 (성공 tool 정합 유지).
/// `register_mcp_tools` 의 inner loop 자리 + 외부 통합 test 의 *spawn 우회 +
/// register 자체* 진입 자리 (FUG-68 pub 노출, FUG-69 generic 진화).
pub fn register_mcp_server_tools<R>(
    registry: &mut R,
    server_name: &str,
    server: &Arc<McpServer>,
) -> Vec<String>
where
    R: RegisterErased,
{
    let mut warnings = Vec::new();
    for arc_tool in server.tools() {
        let cloned: McpTool = (*arc_tool).clone();
        if let Err(e) = registry.register_erased(Box::new(cloned)) {
            warnings.push(format!("mcp tool register skip ({server_name}): {e}"));
        }
    }
    warnings
}

/// 모든 MCP server graceful shutdown — App 종료 직전 자리. `JoinSet` 으로 병렬
/// shutdown (startup `register_mcp_tools` 의 병렬 spawn 대칭).
///
/// `McpServer::shutdown(self: Arc<Self>)` 가 *내부에서* `Arc::try_unwrap` 진입 +
/// 다른 reference 잔존 시 `McpError::Connect("shutdown: still shared")` 반환.
/// 호출자는 직접 호출 + 결과 warning emit. production 흐름에서는 `AppContext.
/// mcp_servers` 가 1 reference owner + registry 안 tool 은 *값 복제* 보관 (별
/// ownership) 라 항상 마지막 reference 보장.
pub async fn shutdown_mcp_servers(servers: Vec<Arc<McpServer>>) {
    let mut set: JoinSet<Result<(), fug_tools::mcp::McpError>> = JoinSet::new();
    for server in servers {
        set.spawn(async move { server.shutdown().await });
    }
    while let Some(join) = set.join_next().await {
        if let Err(e) = join.expect("MCP shutdown task panic — invariant") {
            eprintln!("warn: mcp shutdown: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, content).expect("write fixture");
        path
    }

    #[test]
    fn parse_mcp_servers_json_empty_returns_no_entries() {
        // Arrange
        let json = r#"{ "mcpServers": {} }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(0, warnings.len());
    }

    #[test]
    fn parse_mcp_servers_json_stdio_default_type_returns_stdio_config() {
        // Arrange — type 키 부재 = stdio default
        let json = r#"{
            "mcpServers": {
                "fs": { "command": "npx", "args": ["-y", "server-fs"] }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, warnings.len());
        assert_eq!(1, entries.len());
        assert_eq!("fs", entries[0].0);
        assert!(matches!(entries[0].1, McpConfig::Stdio(_)));
    }

    #[test]
    fn parse_mcp_servers_json_explicit_http_type_returns_http_config() {
        // Arrange
        let json = r#"{
            "mcpServers": {
                "api": { "type": "http", "url": "https://example.com/mcp" }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, warnings.len());
        assert_eq!(1, entries.len());
        assert!(matches!(entries[0].1, McpConfig::Http(_)));
    }

    #[test]
    fn parse_mcp_servers_json_top_level_key_absent_collects_warning() {
        // Arrange — top-level `mcpServers` 키 부재
        let json = r#"{ "servers": {} }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(1, warnings.len());
        assert!(
            warnings[0].contains("mcpServers"),
            "expected mcpServers in warning, got: {}",
            warnings[0]
        );
    }

    #[test]
    fn parse_mcp_servers_json_stdio_missing_command_collects_warning() {
        // Arrange — stdio entry 필수 `command` 필드 누락
        let json = r#"{
            "mcpServers": {
                "broken": { "args": ["server.js"] }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(1, warnings.len());
        assert!(
            warnings[0].contains("broken") && warnings[0].contains("command"),
            "expected broken + command in warning, got: {}",
            warnings[0]
        );
    }

    #[test]
    fn parse_mcp_servers_json_http_missing_url_collects_warning() {
        // Arrange — http entry 필수 `url` 필드 누락
        let json = r#"{
            "mcpServers": {
                "broken": { "type": "http" }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(1, warnings.len());
        assert!(
            warnings[0].contains("broken") && warnings[0].contains("url"),
            "expected broken + url in warning, got: {}",
            warnings[0]
        );
    }

    #[test]
    fn load_mcp_configs_from_directory_path_collects_io_read_warning() {
        // Arrange — directory path 를 .mcp.json 자리로 → exists() OK 통과,
        // read_to_string 단계에서 IsDir 에러 → warning collect path.
        let dir = TempDir::new().expect("tempdir");
        let dir_as_file = dir.path().to_path_buf();

        // Act
        let (entries, warnings) = load_mcp_configs_from(Some(&dir_as_file), None);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(1, warnings.len());
        assert!(
            warnings[0].contains("read fail"),
            "expected read fail in warning, got: {}",
            warnings[0]
        );
    }

    #[test]
    fn parse_mcp_servers_json_invalid_entry_collects_warning_and_skips() {
        // Arrange — 알 수 없는 type + 정상 entry 1개 (skip + 정상 진입 회귀)
        let json = r#"{
            "mcpServers": {
                "broken": { "type": "websocket", "url": "..." },
                "fs": { "command": "npx" }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert — 정상 entry 1 + 잘못된 entry 1 warning
        assert_eq!(1, entries.len());
        assert_eq!("fs", entries[0].0);
        assert_eq!(1, warnings.len());
        assert!(
            warnings[0].contains("broken") && warnings[0].contains("unknown type"),
            "expected `broken` + `unknown type`, got: {}",
            warnings[0]
        );
    }

    #[test]
    fn parse_mcp_servers_json_stdio_with_env_returns_env_map() {
        // Arrange
        let json = r#"{
            "mcpServers": {
                "fs": {
                    "command": "node",
                    "args": ["server.js"],
                    "env": { "PORT": "3000", "LOG": "debug" }
                }
            }
        }"#;

        // Act
        let (entries, warnings) = parse_mcp_servers_json(json);

        // Assert
        assert_eq!(0, warnings.len());
        let McpConfig::Stdio(cfg) = &entries[0].1 else {
            panic!("expected stdio variant");
        };
        assert_eq!("node", cfg.command);
        assert_eq!(vec!["server.js".to_string()], cfg.args);
        assert_eq!(Some(&"3000".to_string()), cfg.env.get("PORT"));
        assert_eq!(Some(&"debug".to_string()), cfg.env.get("LOG"));
    }

    #[test]
    fn parse_mcp_servers_json_http_with_headers_returns_headers_map() {
        // Arrange — Authorization 외 header 만 — Bearer 인식 회피
        let json = r#"{
            "mcpServers": {
                "api": {
                    "type": "http",
                    "url": "https://example.com/mcp",
                    "headers": { "X-Custom": "v1", "Accept": "application/json" }
                }
            }
        }"#;

        // Act
        let (entries, _) = parse_mcp_servers_json(json);

        // Assert
        let McpConfig::Http(cfg) = &entries[0].1 else {
            panic!("expected http variant");
        };
        assert_eq!("https://example.com/mcp", cfg.url);
        assert_eq!(Some(&"v1".to_string()), cfg.headers.get("X-Custom"));
        assert_eq!(Some(&"application/json".to_string()), cfg.headers.get("Accept"));
        assert!(cfg.auth.is_none());
    }

    #[test]
    fn parse_mcp_servers_json_http_with_bearer_auth_returns_bearer_variant() {
        // Arrange — Authorization: Bearer ... 패턴
        let json = r#"{
            "mcpServers": {
                "api": {
                    "type": "http",
                    "url": "https://example.com/mcp",
                    "headers": { "Authorization": "Bearer secret-token" }
                }
            }
        }"#;

        // Act
        let (entries, _) = parse_mcp_servers_json(json);

        // Assert
        let McpConfig::Http(cfg) = &entries[0].1 else {
            panic!("expected http variant");
        };
        // Authorization header 는 auth 로 흡수 — headers 에는 부재
        assert!(!cfg.headers.contains_key("Authorization"));
        match &cfg.auth {
            Some(McpAuth::Bearer { token }) => assert_eq!("secret-token", token),
            other => panic!("expected Bearer auth, got: {other:?}"),
        }
    }

    #[test]
    fn load_mcp_configs_from_project_only_returns_project_entries() {
        // Arrange
        let dir = TempDir::new().expect("tempdir");
        let project = write_file(
            &dir,
            "project.json",
            r#"{ "mcpServers": { "fs": { "command": "node" } } }"#,
        );

        // Act
        let (entries, warnings) = load_mcp_configs_from(Some(&project), None);

        // Assert
        assert_eq!(0, warnings.len());
        assert_eq!(1, entries.len());
        assert_eq!("fs", entries[0].0);
    }

    #[test]
    fn load_mcp_configs_from_global_only_returns_global_entries() {
        // Arrange
        let dir = TempDir::new().expect("tempdir");
        let global = write_file(
            &dir,
            "global.json",
            r#"{ "mcpServers": { "github": { "command": "gh" } } }"#,
        );

        // Act
        let (entries, warnings) = load_mcp_configs_from(None, Some(&global));

        // Assert
        assert_eq!(0, warnings.len());
        assert_eq!(1, entries.len());
        assert_eq!("github", entries[0].0);
    }

    #[test]
    fn load_mcp_configs_from_both_project_overrides_global_on_conflict() {
        // Arrange — 같은 name "fs" + project 가 다른 command
        let dir = TempDir::new().expect("tempdir");
        let project = write_file(
            &dir,
            "project.json",
            r#"{ "mcpServers": { "fs": { "command": "project-cmd" } } }"#,
        );
        let global = write_file(
            &dir,
            "global.json",
            r#"{ "mcpServers": { "fs": { "command": "global-cmd" } } }"#,
        );

        // Act
        let (entries, warnings) = load_mcp_configs_from(Some(&project), Some(&global));

        // Assert
        assert_eq!(1, entries.len());
        assert_eq!("fs", entries[0].0);
        let McpConfig::Stdio(cfg) = &entries[0].1 else {
            panic!("expected stdio");
        };
        assert_eq!("project-cmd", cfg.command);
        assert_eq!(1, warnings.len());
        assert!(warnings[0].contains("project override global"));
        assert!(warnings[0].contains("fs"));
    }

    #[test]
    fn load_mcp_configs_from_neither_returns_empty() {
        // Act
        let (entries, warnings) = load_mcp_configs_from(None, None);

        // Assert
        assert_eq!(0, entries.len());
        assert_eq!(0, warnings.len());
    }

    #[test]
    fn load_mcp_configs_from_invalid_json_collects_warning() {
        // Arrange — project 가 깨진 JSON
        let dir = TempDir::new().expect("tempdir");
        let project = write_file(&dir, "project.json", "{ not json");
        let global = write_file(
            &dir,
            "global.json",
            r#"{ "mcpServers": { "fs": { "command": "node" } } }"#,
        );

        // Act
        let (entries, warnings) = load_mcp_configs_from(Some(&project), Some(&global));

        // Assert — global 만 진행, project 는 warning + skip
        assert_eq!(1, entries.len());
        assert_eq!("fs", entries[0].0);
        assert_eq!(1, warnings.len());
        assert!(warnings[0].contains("project.json"));
        assert!(warnings[0].contains("json parse"));
    }
}
