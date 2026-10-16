//! 이벤트 루프 본체.
//!
//! `tokio::select!` 4 branch (ctrl-c / ChatEvent stream / TUI event /
//! permission request signal) 를 도는 `RunLoop` self-mutation loop. IdleChat ↔
//! ActiveChat 진화는 `Option` take + `outcome().await` 후 swap 패턴. `--resume`
//! auto-start (`start_auto_resume` / `prefill_history`) 도 본 module 자리.
//! outcome 도착까지의 event drain 은 sibling [`super::drain`] 으로 분리.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

use fug_loop::chat::{ActiveChat, ChatEvent, IdleChat, QuitHandle};
use fug_tools::mcp::McpServer;
use fug_types::{AgentMessage, Committed, MessageRef, NoCustom, SessionId};

use crate::app::chat::skill_dispatch::{
    apply_skill_output_limits_decision, apply_skill_permissions_decision,
    apply_skill_tools_decision,
};
use crate::app::chat::skill_output_limits::SkillOutputLimitsHandle;
use crate::app::chat::skill_policy::SkillPolicyHandle;
use crate::app::chat::slash_entries;
use crate::permission::{PromptChannel, SkillPermissionHandle};
use crate::skill::{DispatchOutcome, SkillIndex, dispatch_skill_compose};
use crate::app::chat::tui::{
    Tui,
    input::history,
    input::{InputAction, InputArea},
    state::{MOUSE_WHEEL_LINES, PopupKind, ViewState},
};

use super::AppContext;
use super::drain::{EventStream, drain_events_until, next_event};
use super::input::{
    HELP_TEXT, InputOutcome, STATUS_AUTOSAVE, STATUS_BUSY, STATUS_BYE, STATUS_CLEAR_UNSUPPORTED,
    STATUS_COMPACT_UNSUPPORTED, STATUS_QUIT_PENDING, handle_input_action, handle_permission_key,
    peek_pending,
};

/// `tokio::select!` 의 *결과만* capture — borrow 분산 회피.
enum StepAction {
    CtrlC,
    ChatEvent(Option<ChatEvent<NoCustom>>),
    PermissionRequest,
    TuiEvent(Option<Event>),
}

/// event loop 의 *self mutation* state — `&mut self` 한 곳 모이게 해 helper
/// method 분할 시 *여러 mutable field parameter list* 노이즈 회피.
pub(super) struct RunLoop<'a> {
    tui: &'a mut Tui,
    view: ViewState,
    input: InputArea,
    idle_opt: Option<IdleChat<NoCustom>>,
    active_opt: Option<ActiveChat<NoCustom>>,
    events_stream: Option<EventStream>,
    quit_requested: bool,
    quit_handle: QuitHandle,
    permission_channel: PromptChannel,
    resume_prompts: Vec<Committed<AgentMessage<NoCustom>>>,
    /// FUG-54 — `/skill:<name>` dispatch 의 lookup index.
    skill_index: SkillIndex,
    /// FUG-63 — skill turn 의 *허용 tool subset* 활성/비활성 핸들.
    skill_policy_handle: SkillPolicyHandle,
    /// FUG-67 — skill turn 의 *category 별 permission 정책* 활성/비활성 핸들.
    skill_permission_handle: SkillPermissionHandle,
    /// FUG-64 — skill turn 의 *tool 결과 size cap + spill* 활성/비활성 핸들.
    skill_output_limits_handle: SkillOutputLimitsHandle,
    /// FUG-64 — 정상 종료 자리에서 `cleanup_session_dir` 호출 시 spill 디렉토리
    /// 재구성에 필요 (`$TMPDIR/fug-{session_id}/`).
    session_id: SessionId,
    /// FUG-65 — graceful shutdown 자리. drop 순서 invariant 는 [`AppContext::mcp_servers`] doc 참조.
    mcp_servers: Vec<Arc<McpServer>>,
    /// FUG-150 — 입력 history 파일 경로. `None` = 영구화 OFF (in-memory only).
    /// submit 직후 비동기 flush + 종료 시 동기 flush 에 사용.
    input_history_path: Option<PathBuf>,
}

impl<'a> RunLoop<'a> {
    pub(super) fn new(ctx: AppContext, tui: &'a mut Tui) -> Self {
        let AppContext {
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
        } = ctx;
        // FUG-147 — status line 은 model / turn / activity / ctx / hint 합성.
        // ctx budget 최댓값은 model prefix → context window 매핑 (driver 자임).
        let ctx_max = crate::app::shared::llm::context_window(&model);
        Self {
            tui,
            view: ViewState::new(model, ctx_max),
            // FUG-150 — 디스크에서 로드한 history 로 input 시작 (↑↓ 재호출 영속).
            input: InputArea::with_history(input_history),
            idle_opt: Some(idle),
            active_opt: None,
            events_stream: None,
            quit_requested: false,
            quit_handle,
            permission_channel,
            resume_prompts,
            skill_index,
            skill_policy_handle,
            skill_permission_handle,
            skill_output_limits_handle,
            session_id,
            mcp_servers,
            input_history_path,
        }
    }

    pub(super) async fn run(mut self) -> crate::error::Result<()> {
        self.maybe_auto_start_resume().await;
        self.draw_and_record_metrics()?;
        while !self.should_exit() {
            let action = self.next_step().await;
            self.handle_step(action).await;
            self.draw_and_record_metrics()?;
        }
        self.shutdown().await;
        Ok(())
    }

    /// FUG-81 — render frame 후 LayoutMetrics 를 ViewState 에 기록. 다음
    /// iteration 의 PageUp/Down step + offset clamp + 새 메시지 자리 시야 보존
    /// 정합에 사용.
    fn draw_and_record_metrics(&mut self) -> crate::error::Result<()> {
        let metrics = self.tui.draw(&self.view, &self.input)?;
        self.view
            .set_layout_metrics(metrics.viewport_height, metrics.total_lines);
        Ok(())
    }

    fn should_exit(&self) -> bool {
        self.quit_requested && self.active_opt.is_none()
    }

    /// FUG-93 — `--resume <id>` 진입 자리. `setup` 의 `resume_prompts` 가 *2 자리*
    /// 동시 흐름:
    /// - kernel actor 의 `state.transcript` *사전 주입* (builder 자리
    ///   `.preload_transcript(...)` chain 으로 이미 흘러감).
    /// - 본 메서드 자리 `prefill_history` 가 동일 prompts 로 *TUI 화면 채움*.
    ///
    /// 그 후 `idle.resume()` 호출 자리 `KernelCommand::Resume` → `setup.transcript.
    /// last()` 검증. preload(last = User / ToolResult) 자리 `Ok(())` → A2 진입.
    /// 디스크 부재 또는 empty 자리는 본 메서드 early return (`resume_prompts.
    /// is_empty()`) 으로 새 session 자연 시작 — `.resume()` 미호출.
    ///
    /// 기존 자리 `.start(prompts)` 호출은 `KernelCommand::Start { prompts }` 자리
    /// `state.pending = prompts` → commit 발화 → jsonl 중복 쓰기 결함 (FUG-93).
    async fn maybe_auto_start_resume(&mut self) {
        if self.resume_prompts.is_empty() {
            return;
        }
        let prompts = std::mem::take(&mut self.resume_prompts);
        let idle = self.idle_opt.take().expect("idle present at startup");
        let active = start_auto_resume(&mut self.view, idle, prompts).await;
        self.events_stream = Some(Box::pin(active.events()));
        self.active_opt = Some(active);
    }

    async fn next_step(&mut self) -> StepAction {
        tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => StepAction::CtrlC,
            ev = next_event(&mut self.events_stream), if self.events_stream.is_some() => StepAction::ChatEvent(ev),
            () = self.permission_channel.request.notified() => StepAction::PermissionRequest,
            tui_event = self.tui.next_event() => StepAction::TuiEvent(tui_event),
        }
    }

    async fn handle_step(&mut self, action: StepAction) {
        match action {
            StepAction::CtrlC => self.on_ctrl_c(),
            StepAction::ChatEvent(ev) => self.on_chat_event(ev).await,
            StepAction::PermissionRequest => self.on_permission_request().await,
            StepAction::TuiEvent(ev) => self.on_tui_event(ev).await,
        }
    }

    fn on_ctrl_c(&mut self) {
        self.request_quit();
    }

    async fn on_chat_event(&mut self, ev: Option<ChatEvent<NoCustom>>) {
        let Some(event) = ev else {
            // stream 종료 — active still alive 면 outcome 수령.
            if self.active_opt.is_some() {
                self.complete_active().await;
            } else {
                self.events_stream = None;
            }
            return;
        };
        let is_end = matches!(event, ChatEvent::AgentEnd);
        self.view.apply(&event);
        if is_end {
            self.complete_active().await;
            self.view.pending_permission = None;
        }
    }

    async fn on_permission_request(&mut self) {
        self.view.pending_permission = peek_pending(&self.permission_channel.state).await;
    }

    async fn on_tui_event(&mut self, ev: Option<Event>) {
        match ev {
            Some(Event::Key(key)) => self.on_key_event(key).await,
            // FUG-81 — mouse wheel up/down → ViewState scroll 직접 갱신. 다른
            // mouse kind (Down/Up/Drag/Moved) 는 *현재 무관* — silent skip.
            Some(Event::Mouse(mouse)) => self.on_mouse_event(mouse),
            // FUG-148 — bracketed paste 통째 content. threshold 검사 후 placeholder
            // 또는 일반 텍스트 insert.
            Some(Event::Paste(content)) => self.on_paste(content),
            _ => {}
        }
    }

    async fn on_key_event(&mut self, key: KeyEvent) {
        // FUG-148/152/149 — popup 열림 자리 key 는 popup 우선. PasteExpand 는 완전
        // 모달, SlashAutocomplete 는 반모달(↑↓/Tab/Enter/Esc 만 소비). 소비되면
        // 하위(permission/input) 라우팅 차단.
        if route_popup_key(&mut self.view, &mut self.input, key) {
            return;
        }
        if self.view.pending_permission.is_some() {
            handle_permission_key(
                key,
                &self.permission_channel.state,
                &self.permission_channel.decision,
                &mut self.view,
            )
            .await;
        } else {
            let action = self.input.handle_key(key);
            // FUG-150 — submit 직후 history 가 갱신됐을 수 있어 비동기 flush. dedup/
            // blank 으로 실제 변화가 없어도 atomic full-rewrite 라 무해(idempotent).
            let is_submit = matches!(action, InputAction::Submit(_));
            let outcome = handle_input_action(action);
            self.apply_input_outcome(outcome).await;
            // FUG-149 — edit 결과로 autocomplete popup open/update/close.
            refresh_autocomplete(&mut self.view, &self.input, &self.skill_index);
            if is_submit {
                self.persist_history();
            }
        }
    }

    /// FUG-150 — 현재 history 스냅샷을 *비동기* atomic flush (fire-and-forget,
    /// 입력 latency 0 — R2). 경로 부재(None) 또는 flush 에러는 silent
    /// (in-memory only degrade — R1). 최종 상태 보장은 `shutdown` 의 동기 flush.
    fn persist_history(&self) {
        let Some(path) = self.input_history_path.clone() else {
            return;
        };
        let snapshot = self.input.history_snapshot();
        tokio::task::spawn_blocking(move || {
            let _ = history::flush(&path, &snapshot);
        });
    }

    /// FUG-148 — bracketed paste content 처리. popup / permission 중엔 무시.
    /// threshold(≥10 line OR ≥200 char) 초과면 placeholder, 미만이면 일반 텍스트.
    fn on_paste(&mut self, content: String) {
        if self.view.popup.is_some() || self.view.pending_permission.is_some() {
            return;
        }
        if should_placeholder(&content) {
            self.input.insert_paste(content);
        } else {
            self.input.insert_str(&content);
        }
    }

    fn on_mouse_event(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::ScrollUp => self.view.scroll_line_up(MOUSE_WHEEL_LINES),
            MouseEventKind::ScrollDown => self.view.scroll_line_down(MOUSE_WHEEL_LINES),
            _ => {}
        }
    }

    async fn complete_active(&mut self) {
        let Some(active) = self.active_opt.take() else {
            self.events_stream = None;
            return;
        };
        let (_outcome, idle) =
            drain_events_until(&mut self.events_stream, active.outcome(), &mut self.view).await;
        self.idle_opt = Some(idle);
        self.events_stream = None;
    }

    async fn apply_input_outcome(&mut self, outcome: InputOutcome) {
        match outcome {
            InputOutcome::Idle => {}
            InputOutcome::Quit => self.request_quit(),
            InputOutcome::StartTurn(line) => self.start_turn(line).await,
            InputOutcome::Help => self.view.status = HELP_TEXT.into(),
            InputOutcome::UnknownSlash(name) => {
                self.view.status = format!("unknown command: /{name}");
            }
            InputOutcome::AutoSaveAck => self.view.status = STATUS_AUTOSAVE.into(),
            InputOutcome::CompactNotice => self.view.status = STATUS_COMPACT_UNSUPPORTED.into(),
            InputOutcome::ClearNotice => self.view.status = STATUS_CLEAR_UNSUPPORTED.into(),
            InputOutcome::Skill { name, args } => self.dispatch_skill(name, args).await,
            // FUG-148/152 — Ctrl+E → 인접 paste content 로 expand popup 열기.
            InputOutcome::ExpandPaste { id } => open_paste_expand(&mut self.view, &self.input, id),
            InputOutcome::ScrollPageUp => self.view.scroll_page_up(),
            InputOutcome::ScrollPageDown => self.view.scroll_page_down(),
            InputOutcome::ScrollHalfPageUp => self.view.scroll_half_page_up(),
            InputOutcome::ScrollHalfPageDown => self.view.scroll_half_page_down(),
            InputOutcome::ScrollToTop => self.view.scroll_to_top(),
            InputOutcome::ScrollToBottom => self.view.scroll_to_bottom(),
        }
    }

    fn request_quit(&mut self) {
        self.quit_requested = true;
        self.quit_handle.request_quit();
        self.view.status = if self.active_opt.is_some() {
            STATUS_QUIT_PENDING.into()
        } else {
            STATUS_BYE.into()
        };
    }

    async fn start_turn(&mut self, line: String) {
        let Some(idle) = self.idle_opt.take() else {
            self.view.status = STATUS_BUSY.into();
            return;
        };
        let active = idle.start_with_text(line).await;
        self.events_stream = Some(Box::pin(active.events()));
        self.active_opt = Some(active);
    }

    /// `/skill:<name>` dispatch (FUG-54 + FUG-63 + FUG-67 + FUG-92) — `Unknown` →
    /// status, `Compose` → 3 handle `apply_*_decision` (Some → activate / None →
    /// deactivate) + `start_with_text` (idle) 또는 `follow_up_text` (active).
    ///
    /// 정책 sticky (FUG-92): `apply_*_decision` 함수 *외부에서* deactivate 호출
    /// *없음* — 후속 plain user input *입력 시* 정책 그대로 유지. 다른
    /// `/skill:` *진입 시* `apply_*_decision` 가 *새 frontmatter* (Some / None)
    /// 로 정책 교체. session 종료 시 handle drop.
    async fn dispatch_skill(&mut self, name: String, args: Option<String>) {
        match dispatch_skill_compose(&name, args.as_deref(), &self.skill_index) {
            DispatchOutcome::Unknown => {
                self.view.status = format!("unknown skill: {name}");
            }
            DispatchOutcome::Compose {
                text,
                tools,
                permissions,
                output_limits,
            } => {
                apply_skill_tools_decision(&self.skill_policy_handle, tools).await;
                apply_skill_permissions_decision(&self.skill_permission_handle, permissions).await;
                apply_skill_output_limits_decision(&self.skill_output_limits_handle, output_limits)
                    .await;
                match &self.active_opt {
                    Some(active) => {
                        if let Err(e) = active.follow_up_text(text).await {
                            self.view.status = format!("skill dispatch failed: {e}");
                        }
                    }
                    None => self.start_turn(text).await,
                }
            }
        }
    }

    async fn shutdown(mut self) {
        // FUG-150 — 종료 직전 최신 history 를 동기 flush 보장. in-flight 비동기
        // flush 와 무관히 최종 상태 영구화 (atomic rename 이라 마지막 쓰기 승리).
        // 경로 부재 / 에러는 silent (R1).
        if let Some(path) = &self.input_history_path {
            let _ = history::flush(path, &self.input.history_snapshot());
        }
        if let Some(idle) = self.idle_opt.take() {
            idle.shutdown().await;
        }
        // FUG-65 — idle drop 직후 자리. idle 안 registry 가 *값 복제* 보관한
        // MCP tool peer reference 가 *별 ownership* 이라 server 의 Arc 마지막
        // reference 보장. Arc::try_unwrap 진입 후 graceful close.
        crate::app::shared::mcp::shutdown_mcp_servers(self.mcp_servers).await;
        // FUG-64 — spill 디렉토리 cleanup (정상 종료 자리). 실패 silent warn —
        // 다음 시작 자리의 sweep_stale_dirs 가 7-day 만료 후 청소 자연.
        let session_dir =
            crate::app::chat::skill_output_limits::tmp_root().join(format!("fug-{}", self.session_id.0));
        if let Err(err) = crate::app::chat::skill_output_limits::cleanup_session_dir(&session_dir) {
            eprintln!("warn: spill cleanup failed: {err}");
        }
    }
}

/// FUG-93 — `maybe_auto_start_resume` 의 *순수 자리 본체*. `view` 채움 +
/// `IdleChat::resume()` 호출 자리 2 책임 자리. RunLoop 의 method 자리는 본
/// 함수 자리 *self field wiring 자리* 만.
///
/// `idle.resume()` 자리는 `KernelCommand::Resume` 발화 — kernel actor 자리
/// `setup.transcript.last()` 검증 자리. `IdleChatBuilder.preload_transcript(...)`
/// 가 spawn-time 자리 자리 actor `state.transcript` 사전 주입 후 본 함수 자리
/// 진입 자리 *.resume() 자리 호출* 자리 PASS path 자연 (transcript.last() =
/// User / ToolResult 자리). Assistant last 자리는 `Stop::ResumeIdle` 자연
/// 흐름 (FUG-95) — routing 자리 `ChatEvent::RunEnded { stop: ResumeIdle }`
/// 발화 후 *알림 부재* (사용자 새 input 시 새 run 진입). 빈 transcript
/// 자리는 `Stop::InvalidResume` 자연 흐름 — Error notice 표시.
///
/// 본 fix 이전 자리 `idle.start(prompts)` 호출은 `KernelCommand::Start { prompts }`
/// 자리 `state.pending = prompts` → commit 발화 → jsonl 중복 쓰기 결함 (FUG-93).
async fn start_auto_resume(
    view: &mut ViewState,
    idle: IdleChat<NoCustom>,
    prompts: Vec<Committed<AgentMessage<NoCustom>>>,
) -> ActiveChat<NoCustom> {
    prefill_history(view, &prompts);
    idle.resume().await
}

/// `--resume` 시 transcript 를 ViewState history 에 사전 채움.
fn prefill_history(view: &mut ViewState, prompts: &[Committed<AgentMessage<NoCustom>>]) {
    for committed in prompts {
        view.apply(&ChatEvent::MessageEnd {
            message: MessageRef::Committed(Arc::new(committed.clone())),
        });
    }
}

/// FUG-148 — paste 가 placeholder 화 대상인지 — `≥10 line OR ≥200 char` (inclusive).
fn should_placeholder(content: &str) -> bool {
    content.lines().count() >= PASTE_LINE_THRESHOLD
        || content.chars().count() >= PASTE_CHAR_THRESHOLD
}

/// FUG-148 — placeholder 화 line 임계값 (inclusive).
const PASTE_LINE_THRESHOLD: usize = 10;
/// FUG-148 — placeholder 화 char 임계값 (inclusive).
const PASTE_CHAR_THRESHOLD: usize = 200;

/// FUG-148 — popup 닫기 키 — `Esc` 또는 `Ctrl+E`(Press only, enhancement 가드).
fn is_popup_close_key(key: KeyEvent) -> bool {
    if key.kind != KeyEventKind::Press {
        return false;
    }
    matches!(key.code, KeyCode::Esc)
        || (matches!(key.code, KeyCode::Char('e')) && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// FUG-152/149 — popup 열림 시 key 라우팅. 반환값 = key 소비 여부(=하위 라우팅 차단).
///
/// - popup 부재 → `false`(permission/input 라우팅 계속).
/// - `PasteExpand`(완전 모달) → 닫기 키(Esc/Ctrl+E)면 닫고 *항상* `true`.
/// - `SlashAutocomplete`(반모달) → [`route_autocomplete_key`] 위임(nav 키만 소비).
fn route_popup_key(view: &mut ViewState, input: &mut InputArea, key: KeyEvent) -> bool {
    if view.popup.is_none() {
        return false;
    }
    if matches!(view.popup, Some(PopupKind::SlashAutocomplete { .. })) {
        return route_autocomplete_key(view, input, key);
    }
    // PasteExpand — 완전 모달.
    if is_popup_close_key(key) {
        view.popup = None;
    }
    true
}

/// FUG-149 — SlashAutocomplete popup 의 반모달 nav. ↑↓(순환)/Tab·Enter(선택→교체+
/// 닫기)/Esc(닫기, 버퍼 보존) 만 소비. 그 외 키는 `false`(편집으로 통과 → refresh
/// 가 popup 갱신). 비-Press 도 통과(InputArea 가 어차피 Ignore).
fn route_autocomplete_key(view: &mut ViewState, input: &mut InputArea, key: KeyEvent) -> bool {
    let Some(PopupKind::SlashAutocomplete { entries, selected, .. }) = &mut view.popup else {
        return false;
    };
    if key.kind != KeyEventKind::Press {
        return false;
    }
    let len = entries.len();
    if len == 0 {
        view.popup = None;
        return true;
    }
    match key.code {
        KeyCode::Up => {
            *selected = (*selected + len - 1) % len;
            true
        }
        KeyCode::Down => {
            *selected = (*selected + 1) % len;
            true
        }
        KeyCode::Tab | KeyCode::Enter => {
            let trigger = entries[*selected].trigger.clone();
            view.popup = None;
            input.replace_line_head_slash(&trigger);
            true
        }
        KeyCode::Esc => {
            view.popup = None;
            true
        }
        _ => false,
    }
}

/// FUG-149 — input edit 후 autocomplete popup 갱신. line-head slash 토큰이 있고
/// 매치가 있으면 open/update(selected 0), 토큰이 사라지거나 매치 0 이면 close.
/// PasteExpand(완전 모달) 진행 중엔 관여 안 함.
fn refresh_autocomplete(view: &mut ViewState, input: &InputArea, skill_index: &SkillIndex) {
    if matches!(view.popup, Some(PopupKind::PasteExpand { .. })) {
        return;
    }
    match input.line_head_slash_query() {
        Some(query) => {
            let all = slash_entries::all_entries(skill_index);
            let entries = slash_entries::filter_entries(&all, &query);
            view.popup = (!entries.is_empty()).then_some(PopupKind::SlashAutocomplete {
                entries,
                selected: 0,
                query,
            });
        }
        None => {
            if matches!(view.popup, Some(PopupKind::SlashAutocomplete { .. })) {
                view.popup = None;
            }
        }
    }
}

/// FUG-152 — `ExpandPaste { id }` glue — `id` 의 paste content 가 조회되면 expand
/// popup 을 연다. id 미존재(이미 사라진 placeholder 등)면 무변경(no-op).
fn open_paste_expand(view: &mut ViewState, input: &InputArea, id: u32) {
    if let Some(content) = input.paste_content(id) {
        view.popup = Some(PopupKind::PasteExpand {
            content: content.to_string(),
        });
    }
}

#[cfg(test)]
mod tests;
