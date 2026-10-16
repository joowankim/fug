//! `App::run` — fug 의 entry.
//!
//! setup phase: SessionPaths 해소 + `build_llm_client` (FUG-79 — `--model`
//! prefix 분기 + env 분기) + `PermissionPromptBehavior` + `QuitBehavior` +
//! Option `CompactingBehavior` 합성 + `JsonlPersister` + `IdleChat` 조립.
//!
//! event loop: `tokio::select!` 4 branch (ctrl-c / ChatEvent stream / TUI
//! event / permission request signal). IdleChat ↔ ActiveChat 진화는 `Option`
//! take + `outcome().await` 후 swap 패턴.

pub mod behavior;
mod drain;
mod event_loop;
mod input;
mod setup;
pub mod skill_dispatch;
pub mod skill_output_limits;
pub mod skill_policy;
pub mod slash_entries;
pub mod tui;

pub use setup::setup;

use std::path::PathBuf;
use std::sync::Arc;

use fug_loop::chat::{IdleChat, QuitHandle};
use fug_tools::mcp::McpServer;
use fug_types::{AgentMessage, Committed, NoCustom, SessionId};

use crate::app::chat::skill_output_limits::SkillOutputLimitsHandle;
use crate::app::chat::skill_policy::SkillPolicyHandle;
use crate::app::chat::tui::Tui;
use crate::app::chat::tui::input::history::History;
use crate::cli::{ChatArgs, Cli};
use crate::config::AppConfig;
use crate::error::Result;
use crate::permission::{PromptChannel, SkillPermissionHandle};
use crate::skill::SkillIndex;

use self::event_loop::RunLoop;

/// 시작 시점 setup 결과 + event loop 가 사용할 공유 state.
pub struct AppContext {
    /// 조립 완료 IdleChat — typestate `NoCustom`.
    pub idle: IdleChat<NoCustom>,
    /// `/quit` 발동 핸들.
    pub quit_handle: QuitHandle,
    /// permission 공유 채널 — UI 와 behavior 가 동일 channel 보유. UI 가 state
    /// lock 후 decision 채우고 `channel.decision` 알림.
    pub permission_channel: PromptChannel,
    /// 현재 session id (resume 시 입력 id, 아니면 generated).
    pub session_id: SessionId,
    /// 사용 중 모델 이름 — status line 표시용.
    pub model: String,
    /// `--resume` 시 디스크 transcript — 첫 `start(prompts)` 진입 자리.
    pub resume_prompts: Vec<Committed<AgentMessage<NoCustom>>>,
    /// FUG-54 — startup eager scan 결과. `/skill:<name>` dispatch 자리에서
    /// lookup. warning 은 setup 이 이미 stderr 출력 (TUI raw mode 진입 *전*).
    pub skill_index: SkillIndex,
    /// FUG-63 — skill turn 의 *허용 tool subset* 활성/비활성 핸들. RunLoop 가
    /// `/skill:<name>` dispatch 직후 `activate(set)`. 후속 plain user input
    /// *입력 시* 정책 *유지* — 다른 `/skill:` 진입 (새 정책으로 교체) 또는
    /// session 종료 (handle drop) 까지 sticky (FUG-92).
    pub skill_policy_handle: SkillPolicyHandle,
    /// FUG-67 — skill turn 의 *category 별 permission 정책* 활성/비활성 핸들.
    /// RunLoop 가 `/skill:<name>` dispatch 직후 `activate(perms)`. 후속 plain user
    /// input *입력 시* 정책 *유지* — 다른 `/skill:` 진입 또는 session 종료까지
    /// sticky (FUG-92). `skill_policy_handle` 옆 field.
    pub skill_permission_handle: SkillPermissionHandle,
    /// FUG-64 — skill turn 의 *tool 결과 size cap + spill* 활성/비활성 핸들.
    /// `skill_permission_handle` 옆 field. RunLoop 가 dispatch_skill 직후
    /// `activate(limits)`. 후속 plain user input *입력 시* cap *유지* — 다른
    /// `/skill:` 진입 또는 session 종료까지 sticky (FUG-92).
    pub skill_output_limits_handle: SkillOutputLimitsHandle,
    /// FUG-65 — MCP server handle 묶음 (graceful shutdown 자리). drop 순서
    /// invariant — `idle` field 가 *먼저* drop 되어야 registry 안 tool 의 peer
    /// reference 해제 + server handle 의 마지막 reference 보장. struct field
    /// 선언 순서대로 drop (Rust 1.0+) — `mcp_servers` 가 마지막 자리.
    pub mcp_servers: Vec<Arc<McpServer>>,
    /// FUG-150 — 디스크에서 로드한 입력 history (↑↓ 재호출 + 영구화 시작점).
    /// 경로 부재 시 빈 History.
    pub input_history: History,
    /// FUG-150 — 입력 history 파일 경로. `None` = 경로 해소 실패(영구화 OFF,
    /// in-memory only degrade). RunLoop 가 submit·종료 자리 flush 에 사용.
    pub input_history_path: Option<PathBuf>,
}

/// fug 의 chat 진입. main.rs 의 `Commands::Chat`(또는 무인자 default) 분기가 호출.
pub struct App;

impl App {
    /// entry — setup → TUI 진입 → event loop → graceful shutdown.
    ///
    /// `tokio::select!` 4 branch (ctrl-c / ChatEvent / TUI event / permission
    /// signal) + IdleChat ↔ ActiveChat 진화. quit 요청 시 *현재 turn 완료 후*
    /// 자연 종료. 공통 옵션은 `cli` (global), chat 전용은 `args` (`ChatArgs`).
    pub async fn run(cli: &Cli, args: ChatArgs, config: AppConfig) -> Result<()> {
        let ctx = setup(cli, &args, config).await?;
        let mut tui = Tui::enter()?;
        run_loop(ctx, &mut tui).await
    }
}

/// main event loop entry — `RunLoop` 캡슐화한 self-mutation loop 호출.
async fn run_loop(ctx: AppContext, tui: &mut Tui) -> Result<()> {
    RunLoop::new(ctx, tui).run().await
}
