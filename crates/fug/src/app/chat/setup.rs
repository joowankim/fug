//! setup / config / 조립.
//!
//! `App::run` 의 setup phase — config / CLI merge + SessionPaths 해소 +
//! `build_llm_client` + permission / quit / skill behavior 합성 + MCP 자동
//! 로드 + `IdleChat` 조립 → `AppContext`. 모든 wiring 이 *TUI raw mode 진입
//! 전* 자리라 warning 을 stderr 로 안전 출력.

use fug_jsonl_persister::JsonlPersister;
use fug_kernel::KernelConfig;
use fug_loop::chat::{ChatToolRegistry, CompactingBehavior, IdleChat, QuitBehavior};
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};

use crate::app::chat::behavior::AppBehavior;
use crate::app::chat::skill_policy::SkillPolicyBehavior;
use crate::app::chat::tui::input::history;
use crate::app::shared::llm::{AppLlm, build_llm_client};
use crate::app::shared::mcp;
use crate::app::shared::pick::{pick_max_tokens, pick_model, pick_system_prompt};
use crate::app::shared::session::{SessionPaths, generate_session_id};
use crate::cli::{ChatArgs, Cli};
use crate::config::AppConfig;
use crate::error::{AppError, Result};
use crate::permission::{
    PermissionPolicy, PermissionPromptBehavior, PromptChannel, SkillPermissionHandle,
};
use crate::skill::{SkillIndex, discover_skills};

use super::AppContext;

/// 모든 wiring — config / CLI merge + IdleChat 조립.
///
/// FUG-54 — `discover_skills` 호출 + warning stderr 출력 자리. *TUI raw mode
/// 진입 전* 자리 (`App::run` 의 `Tui::enter()` 보다 *앞* 흐름) — raw mode 안
/// stderr 출력 시 화면 깨짐 방지.
pub async fn setup(cli: &Cli, args: &ChatArgs, config: AppConfig) -> Result<AppContext> {
    // FUG-64 — 앱 시작 자리에서 7-day 초과 spill 디렉토리 sweep (D9). crash orphan
    // 정리. silent best-effort (실패 시 다음 시작에서 재시도 자연).
    crate::app::chat::skill_output_limits::sweep_stale_dirs(
        &crate::app::chat::skill_output_limits::tmp_root(),
        crate::app::chat::skill_output_limits::STALE_DIR_MAX_AGE,
    );

    let system_prompt = merged_system_prompt(cli, &config);
    let max_tokens = pick_max_tokens(cli.max_tokens, config.default.max_tokens);
    let model = pick_model(cli.model.as_deref(), config.default.model.as_deref());
    let session_paths = SessionPaths::resolve(
        cli.sessions_dir.as_deref(),
        config.default.sessions_dir.as_deref(),
    )?;
    let session_id = resolve_session_id(cli);
    let skill_index = discover_skills(&args.skill, args.no_skills);
    emit_skill_warnings(&skill_index);
    let llm = build_llm_client(&model, cli.api_key.as_deref())?;
    let (permission, permission_channel, skill_permission_handle) =
        build_permission(&config, args.yolo).await;
    let (quit, quit_handle) = QuitBehavior::new();
    // FUG-63 — skill turn 의 *허용 tool subset* 강제. handle 은 AppContext 가
    // 보유 → RunLoop 가 dispatch_skill / plain input 분기에서 activate / deactivate.
    let (skill_policy, skill_policy_handle) = SkillPolicyBehavior::new();
    // FUG-64 — skill turn 의 *tool 결과 size cap + spill*. handle 은 AppContext 가
    // 보유 → RunLoop 가 dispatch_skill / plain input 분기에서 activate / deactivate.
    let (skill_output_limits, skill_output_limits_handle) =
        crate::app::chat::skill_output_limits::SkillOutputLimitsBehavior::new(&session_id);
    let behavior = AppBehavior::new(
        quit,
        skill_policy,
        permission,
        compacting_from_config(&config),
        skill_output_limits,
    );
    let persister = JsonlPersister::new(session_paths.dir());
    let resume_prompts = load_resume_prompts(&persister, &session_id, cli.resume.is_some()).await?;
    let mut tools = build_chat_tool_registry(cli.no_default_tools);
    // FUG-65 — `.mcp.json` (project + global) 자동 로드 + 병렬 spawn + register.
    // partial failure 정합 (FUG-54 skill discovery 패턴) — 잘못된 entry 또는
    // spawn 실패는 warning collect + 그 server 만 skip. emit_mcp_warnings 가
    // skill_warnings 옆 자리 (TUI raw mode 진입 *전*).
    let (mcp_configs, mut mcp_warnings) = mcp::load_mcp_configs();
    let (mcp_servers, register_warnings) =
        mcp::register_mcp_tools(&mut tools, mcp_configs).await;
    mcp_warnings.extend(register_warnings);
    emit_mcp_warnings(&mcp_warnings);
    // FUG-150 — 입력 history 디스크 로드. 경로 해소 실패(None) 또는 파일 부재면
    // 빈 History (in-memory only degrade, R1). dir 생성은 첫 flush 자리(submit/종료).
    let input_history_path = history::input_history_path();
    let input_history = input_history_path
        .as_deref()
        .map(history::load)
        .unwrap_or_default();
    let idle = build_idle(IdleParams {
        llm,
        behavior,
        tools,
        persister,
        session_id: session_id.clone(),
        system_prompt,
        max_turns: cli.max_turns,
        model: model.clone(),
        max_tokens,
        // FUG-93 — kernel actor state.transcript 사전 주입. RunLoop 의
        // prefill_history 자리 (화면 표시) 가 동일 prompts 의 *별 view 채움* 책임
        // 보유 — 두 자리 모두 같은 디스크 transcript 가 자리. clone 으로 분기.
        resume_prompts: resume_prompts.clone(),
    })
    .await;
    Ok(AppContext {
        idle,
        quit_handle,
        permission_channel,
        session_id,
        model,
        resume_prompts,
        skill_index,
        skill_policy_handle,
        skill_permission_handle,
        skill_output_limits_handle,
        mcp_servers,
        input_history,
        input_history_path,
    })
}

/// `SkillIndex.warnings` 각 줄을 stderr 출력. setup 시점 (TUI raw mode 진입 *전*)
/// 호출 자리. 정상 흐름 (warning 0) 은 silent.
fn emit_skill_warnings(index: &SkillIndex) {
    for warning in &index.warnings {
        eprintln!("warn: {warning}");
    }
}

/// MCP config load / register 단계의 warning 각 줄을 stderr 출력. setup 시점
/// (TUI raw mode 진입 *전*) 호출 자리. `emit_skill_warnings` 패턴 정합 — 정상
/// 흐름 (warning 0) 은 silent.
fn emit_mcp_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warn: mcp: {warning}");
    }
}

/// chat-cli 의 built-in default system prompt (FUG-84).
///
/// cli `--system-prompt` 와 config `[default].system_prompt` 둘 다 부재 시
/// 본 문자열이 fallback. LLM 에게 *역할 + 응답 스타일* 만 안내 — 도구
/// capability 자체는 wire 의 `tools` 필드 (FUG-83) 가 일차 자리이므로 본
/// prompt 에 도구 목록 합성 부재.
///
/// 영어 default — 매 turn 마다 wire 에 포함되는 system prompt 의 *누적 토큰
/// 비용* 을 최소화. 한국어는 UTF-8 / LLM tokenizer 양쪽에서 영어보다 1-3 배
/// 토큰 소모하고, system prompt 는 매 turn 누적이라 차이가 크다. 응답 언어
/// 자체는 *사용자 입력 언어* 가 결정되도록 `"Respond in the same language as
/// the user's message."` 한 문장으로 강제 — 영어 prompt + 한국어 입력 자리
/// 응답 한국어 도출 정상.
pub(crate) const BUILTIN_SYSTEM_PROMPT: &str = "You are a coding assistant \
running inside fug. Use the registered tools to read and modify \
files, run shell commands, and gather information needed to help the user. \
Keep responses concise. Call tools when verification or execution is needed \
before answering. Respond in the same language as the user's message.";

/// system_prompt 결정 — cli > config > [`BUILTIN_SYSTEM_PROMPT`] (FUG-84).
///
/// 공통 우선순위(cli > config)는 `app::shared::pick::pick_system_prompt` 가 처리하고,
/// chat 전용 built-in fallback 은 본 함수가 덧씌운다 — *항상 Some 반환* 보장
/// (호출자 `build_idle` 의 `Option<String>` 처리 자리 그대로).
fn merged_system_prompt(cli: &Cli, config: &AppConfig) -> Option<String> {
    pick_system_prompt(
        cli.system_prompt.as_deref(),
        config.default.system_prompt.as_deref(),
    )
    .or_else(|| Some(BUILTIN_SYSTEM_PROMPT.to_string()))
}

fn resolve_session_id(cli: &Cli) -> SessionId {
    match cli.resume.as_deref() {
        Some(id) => SessionId(id.to_string()),
        None => generate_session_id("chat"),
    }
}

/// `--resume` 시 디스크 transcript 로드 — 부재 시 빈 Vec. ChatToolRegistry 의
/// *0 tool* default (kernel `EchoTool` 가 doc 예시 만 — 실 pub 부재) 는 사용자
/// 자작 도구 등록 README 가이드로 처리.
async fn load_resume_prompts(
    persister: &JsonlPersister,
    session_id: &SessionId,
    is_resume: bool,
) -> Result<Vec<Committed<AgentMessage<NoCustom>>>> {
    if !is_resume {
        return Ok(Vec::new());
    }
    IdleChat::<NoCustom>::load_session_for_resume(persister, session_id)
        .await
        .map_err(|e| AppError::Config(format!("resume load 실패: {e}")))
}

async fn build_permission(
    config: &AppConfig,
    yolo: bool,
) -> (
    PermissionPromptBehavior,
    PromptChannel,
    SkillPermissionHandle,
) {
    let channel = PromptChannel::new();

    // FUG-67 — `PermissionPolicy::from_config_and_yolo` 가 yolo / env / config
    // 의 OR 합성 + bash / write / mcp 의 frozen view 조립. config.allow_tools
    // 는 `PermissionState.allow_list` 에 prefill (기존 자리 보존).
    let policy = PermissionPolicy::from_config_and_yolo(config, yolo);
    {
        let mut s = channel.state.lock().await;
        for tool_name in &config.permission.allow_tools {
            s.allow_list.insert(tool_name.clone());
        }
    }
    // FUG-67 — `(behavior_state, handle)` pair. behavior 가 state 보유, handle
    // 은 AppContext / RunLoop 의 wiring 자리에 (commit 5).
    let (skill_perms_state, skill_permission_handle) = SkillPermissionHandle::new();
    let behavior = PermissionPromptBehavior::new(channel.clone(), policy, skill_perms_state);
    (behavior, channel, skill_permission_handle)
}

fn compacting_from_config(config: &AppConfig) -> Option<CompactingBehavior> {
    config.compaction.enabled.then(|| CompactingBehavior {
        keep_last: config.compaction.keep_last.unwrap_or(10),
    })
}

/// `build_idle` 의 *조립 인자 묶음* — `IdleChatBuilder` typestate 진화에 필요한
/// 모든 자리. `size-limits.md` 의 파라미터 권장 (≤5) 정합 + 호출측 자가 설명.
struct IdleParams {
    llm: AppLlm,
    behavior: AppBehavior,
    tools: ChatToolRegistry,
    persister: JsonlPersister,
    session_id: SessionId,
    system_prompt: Option<String>,
    max_turns: Option<u32>,
    model: String,
    max_tokens: u32,
    /// FUG-93 — `--resume <id>` 자리 디스크 jsonl 의 transcript 로드 결과.
    /// `IdleChatBuilder.preload_transcript(...)` 로 흘러 kernel actor `state.
    /// transcript` 사전 주입. 새 session 자리 빈 Vec.
    resume_prompts: Vec<Committed<AgentMessage<NoCustom>>>,
}

/// 채팅의 권한은 사람이 정한다 — 답이 늦어도 커널이 대신 결정하지 않도록
/// `permission_deadline` 을 없앤다. 기다리는 동안은 거절이나 abort 로 멈춘다.
fn chat_kernel_config() -> KernelConfig {
    let mut config = KernelConfig::new();
    config.permission_deadline = None;
    config
}

async fn build_idle(params: IdleParams) -> IdleChat<NoCustom> {
    // FUG-48 / FUG-51 — `.model(...)` + `.max_tokens(...)` 편의 chain 진입.
    // Anthropic Messages API 의 max_tokens *required* — pick_max_tokens 가
    // CLI > config > DEFAULT_MAX_TOKENS fallback 보장.
    let mut builder = IdleChat::<NoCustom>::builder()
        .llm(params.llm)
        .config(chat_kernel_config())
        .behavior(params.behavior)
        .tools(params.tools)
        .model(params.model)
        .max_tokens(params.max_tokens)
        .preload_transcript(params.resume_prompts);
    if let Some(prompt) = params.system_prompt {
        builder = builder.system_prompt(prompt);
    }
    if let Some(n) = params.max_turns {
        builder = builder.max_turns(n);
    }
    builder
        .persister(params.persister)
        .session_id(params.session_id)
        .build_with_persister()
        .await
}

/// `--no-default-tools` flag 분기 — flag 부재 시 default 4 tool 등록된 registry,
/// 활성 시 빈 registry 반환 (FUG-63). setup() 의 분기 자리를 *순수 함수* 로 추출 —
/// unit test 가능 자리 + invariant 명시.
///
/// 빈 registry 에 첫 등록이라 DuplicateName 발생 0 — `expect()` 정합 (ground-truth
/// § 6 *panic 은 프로그래머 오류*).
fn build_chat_tool_registry(no_default_tools: bool) -> ChatToolRegistry {
    let mut tools = ChatToolRegistry::new();
    if !no_default_tools {
        crate::app::shared::defaults::register_chat_default_tools(&mut tools)
            .expect("default 4 tool register on empty registry — invariant");
    }
    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_kernel_config_waits_for_the_user_to_answer_permission() {
        assert_eq!(None, chat_kernel_config().permission_deadline);
    }

    #[test]
    fn build_chat_tool_registry_default_registers_four_tools() {
        // arrange + act — flag false (default).
        let registry = build_chat_tool_registry(false);

        // assert — 4 default tool 등록.
        assert_eq!(4, registry.len());
        assert!(registry.find("bash").is_some());
        assert!(registry.find("read").is_some());
        assert!(registry.find("write").is_some());
        assert!(registry.find("edit").is_some());
    }

    #[test]
    fn build_chat_tool_registry_no_default_returns_empty() {
        // arrange + act — flag true (opt-out).
        let registry = build_chat_tool_registry(true);

        // assert — registry 빈 상태.
        assert!(registry.is_empty());
        assert!(registry.find("bash").is_none());
    }

    // ─── FUG-84: merged_system_prompt — 3 단계 fallback ─────────────────

    fn cli_with_system_prompt(prompt: Option<&str>) -> Cli {
        use clap::Parser;
        let mut cli = Cli::try_parse_from(["fug"]).expect("parse default");
        cli.system_prompt = prompt.map(|s| s.to_string());
        cli
    }

    fn config_with_system_prompt(prompt: Option<&str>) -> AppConfig {
        let mut config = AppConfig::default();
        config.default.system_prompt = prompt.map(|s| s.to_string());
        config
    }

    #[test]
    fn merged_system_prompt_returns_cli_when_set() {
        // FUG-84 — cli `--system-prompt` 가 최우선. config / builtin 무관.
        // arrange
        let cli = cli_with_system_prompt(Some("from cli"));
        let config = config_with_system_prompt(Some("from config"));

        // act
        let actual = merged_system_prompt(&cli, &config);

        // assert
        assert_eq!(Some("from cli".to_string()), actual);
    }

    #[test]
    fn merged_system_prompt_returns_config_when_cli_absent() {
        // FUG-84 — cli 부재 + config 명시 → config 반환.
        // arrange
        let cli = cli_with_system_prompt(None);
        let config = config_with_system_prompt(Some("from config"));

        // act
        let actual = merged_system_prompt(&cli, &config);

        // assert
        assert_eq!(Some("from config".to_string()), actual);
    }

    #[test]
    fn merged_system_prompt_returns_builtin_when_both_absent() {
        // FUG-84 — cli + config 둘 다 부재 시 built-in default. 이전 자리
        // None 반환에서 *동작 변경* (Some) 명제.
        // arrange
        let cli = cli_with_system_prompt(None);
        let config = config_with_system_prompt(None);

        // act
        let actual = merged_system_prompt(&cli, &config);

        // assert — 정확히 BUILTIN_SYSTEM_PROMPT 자리 반환.
        assert_eq!(Some(BUILTIN_SYSTEM_PROMPT.to_string()), actual);
    }

    #[test]
    fn merged_system_prompt_builtin_includes_role_anchor() {
        // FUG-84/143 — built-in 문자열 자리 *역할 안내 키워드* 두 자리
        // (`"fug"` + `"coding assistant"`) 포함. prompt wording 변경 시
        // *역할 안내가 사라졌는지* catch.
        // arrange + act
        let prompt = BUILTIN_SYSTEM_PROMPT;

        // assert
        assert!(
            prompt.contains("running inside fug"),
            "BUILTIN_SYSTEM_PROMPT must mention 'fug' for self-identity"
        );
        assert!(
            prompt.contains("coding assistant"),
            "BUILTIN_SYSTEM_PROMPT must mention 'coding assistant' for role anchor"
        );
    }
}
