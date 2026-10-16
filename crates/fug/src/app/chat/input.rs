//! 입력 / 권한 / slash 결정.
//!
//! TUI key event 를 application-level `InputOutcome` 로 번역 (`handle_input_
//! action` / `slash_to_outcome`), permission overlay 표시 중의 key 를
//! `PermissionDecision` 으로 (`handle_permission_key`), permission state 의
//! pending 을 UI view 로 (`peek_pending`) 변환. status line 문구 상수도 본
//! module 자리.

use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::{Mutex, Notify};

use crate::permission::{PermissionDecision, PermissionState};
use crate::slash::{SlashCommand, parse_slash};
use crate::app::chat::tui::{
    input::InputAction,
    state::{PendingPermission, ViewState},
};

pub(super) const HELP_TEXT: &str = "/quit  — finish current turn and exit\n\
     /help  — show this help\n\
     /save  — auto-saved each commit (no-op alert)\n\
     /clear — not supported in this build (start new session via --resume)\n\
     /compact [N] — runtime toggle not yet supported (use --config)";

pub(super) const STATUS_QUIT_PENDING: &str = "quit requested — finishing current turn";
pub(super) const STATUS_BYE: &str = "bye";
pub(super) const STATUS_BUSY: &str = "busy — wait for current turn to finish";
pub(super) const STATUS_AUTOSAVE: &str = "auto-save active (per-commit fsync)";
pub(super) const STATUS_COMPACT_UNSUPPORTED: &str =
    "runtime compaction not supported — set [compaction].enabled in config";
pub(super) const STATUS_CLEAR_UNSUPPORTED: &str =
    "/clear not supported in this build — restart with new --resume to fork";

/// permission state 의 pending → UI 측 표시 view 추출.
pub(super) async fn peek_pending(state: &Arc<Mutex<PermissionState>>) -> Option<PendingPermission> {
    state
        .lock()
        .await
        .pending
        .as_ref()
        .map(|p| PendingPermission {
            tool_name: p.tool_name.clone(),
            args_preview: p.args_preview.clone(),
        })
}

/// permission prompt 표시 중 KeyEvent → PermissionDecision.
///
/// FUG-89 — 자동 allow 차단 의무. *사용자가 overlay 의 제시 키 (`y`/`n`/
/// `a`/`Esc`) 를 명시 입력한 경우만* 결정 발사. terminal event stream 의
/// 부산물 — bracketed paste 비활성 환경에서 paste 의 raw `\r`/`\n` 이 변환된
/// `Enter`, enhanced keyboard mode 의 key release/repeat, modifier 결합 키
/// — 은 모두 silent skip. overlay 가 사용자 입력 전까지 *대기* 유지.
///
/// `KeyCode::Enter → AllowOnce` 매핑 폐기 — 본 매핑이 paste 부산물의 자동
/// allow 회귀 자리였다 (사용자 시점 *일정 시간 후 자동 승인* 양상의 root
/// cause 후보). overlay UI 의 hint 텍스트가 `[y]es / [n]o / [a]lways` 로
/// *명시 키만* 표시하므로 Enter 의존이 user-visible contract 가 아니었음.
pub(super) async fn handle_permission_key(
    key: KeyEvent,
    state: &Arc<Mutex<PermissionState>>,
    decision_signal: &Notify,
    view: &mut ViewState,
) {
    if key.kind != KeyEventKind::Press {
        return;
    }
    let plain = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
    let decision = match key.code {
        KeyCode::Char('y') if plain => Some(PermissionDecision::AllowOnce),
        KeyCode::Char('a') if plain => Some(PermissionDecision::AllowAlways),
        KeyCode::Char('n') if plain => Some(PermissionDecision::Deny),
        KeyCode::Esc => Some(PermissionDecision::Deny),
        _ => None,
    };
    if let Some(d) = decision {
        {
            let mut s = state.lock().await;
            if let Some(pending) = s.pending.as_mut() {
                pending.decision = Some(d);
            }
        }
        view.pending_permission = None;
        decision_signal.notify_one();
    }
}

/// Input action → application-level outcome.
pub(super) enum InputOutcome {
    Idle,
    Quit,
    StartTurn(String),
    Help,
    UnknownSlash(String),
    AutoSaveAck,
    CompactNotice,
    ClearNotice,
    /// `/skill:<name> [args]` (FUG-54) — `RunLoop::dispatch_skill` 진입.
    Skill {
        name: String,
        args: Option<String>,
    },
    /// FUG-148 — `Ctrl+E` (cursor 인접 Paste). RunLoop 가 paste content 로
    /// `ViewState.popup` 을 PasteExpand 로 set.
    ExpandPaste {
        /// expand 대상 Paste segment 의 id.
        id: u32,
    },
    /// FUG-81 — PageUp 키. RunLoop 가 view.scroll_page_up() 호출.
    ScrollPageUp,
    /// FUG-81 — PageDown 키. RunLoop 가 view.scroll_page_down() 호출.
    ScrollPageDown,
    /// FUG-100 — Ctrl+u. RunLoop 가 view.scroll_half_page_up() 호출.
    ScrollHalfPageUp,
    /// FUG-100 — Ctrl+d. RunLoop 가 view.scroll_half_page_down() 호출.
    ScrollHalfPageDown,
    /// FUG-100 — buffer 비어 있을 때 'g'. RunLoop 가 view.scroll_to_top() 호출.
    ScrollToTop,
    /// FUG-100 — buffer 비어 있을 때 'G'. RunLoop 가 view.scroll_to_bottom() 호출.
    ScrollToBottom,
}

pub(super) fn handle_input_action(action: InputAction) -> InputOutcome {
    match action {
        InputAction::Submit(line) => slash_to_outcome(line),
        InputAction::Cancel => InputOutcome::Quit,
        // FUG-147 — '?' (empty buffer) → `/help` 동형.
        InputAction::Help => InputOutcome::Help,
        // FUG-148 — Ctrl+E → paste expand popup.
        InputAction::ExpandPaste { id } => InputOutcome::ExpandPaste { id },
        InputAction::Edit | InputAction::Ignore => InputOutcome::Idle,
        InputAction::ScrollPageUp => InputOutcome::ScrollPageUp,
        InputAction::ScrollPageDown => InputOutcome::ScrollPageDown,
        InputAction::ScrollHalfPageUp => InputOutcome::ScrollHalfPageUp,
        InputAction::ScrollHalfPageDown => InputOutcome::ScrollHalfPageDown,
        InputAction::ScrollToTop => InputOutcome::ScrollToTop,
        InputAction::ScrollToBottom => InputOutcome::ScrollToBottom,
    }
}

pub(super) fn slash_to_outcome(line: String) -> InputOutcome {
    let Some(cmd) = parse_slash(&line) else {
        return if line.trim().is_empty() {
            InputOutcome::Idle
        } else {
            InputOutcome::StartTurn(line)
        };
    };
    match cmd {
        SlashCommand::Quit => InputOutcome::Quit,
        SlashCommand::Help => InputOutcome::Help,
        SlashCommand::Clear => InputOutcome::ClearNotice,
        SlashCommand::Save => InputOutcome::AutoSaveAck,
        SlashCommand::Compact { .. } => InputOutcome::CompactNotice,
        SlashCommand::Skill { name, args } => InputOutcome::Skill { name, args },
        SlashCommand::Unknown(name) => InputOutcome::UnknownSlash(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── FUG-89: handle_permission_key 의 자동 결정 발사 차단 ──────────
    //
    // overlay 표시 중 *사용자가 명시 입력한 제시 키 (`y`/`n`/`a`/`Esc`)* 만
    // 결정 발사. terminal event stream 의 부산물 — paste 의 raw `\r`/`\n` 이
    // 변환된 `Enter`, key release/repeat, modifier 결합 키 — 은 모두 무동작.

    mod handle_permission_key {
        use super::*;
        use crossterm::event::{KeyEventKind, KeyEventState, KeyModifiers};

        use crate::permission::PendingRequest;
        use crate::app::chat::tui::state::PendingPermission;

        /// `KeyEvent` struct literal 헬퍼 — `KeyEvent::new` 가 `KeyEventKind`
        /// 노출 안 하므로 모든 field 명시 자리.
        fn make_key_event(code: KeyCode, modifiers: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
            KeyEvent {
                code,
                modifiers,
                kind,
                state: KeyEventState::NONE,
            }
        }

        /// 공통 Arrange — pending 채워진 `PermissionState` (tool: `echo`) +
        /// `pending_permission` 채워진 `ViewState` 입력. Act 로 `event` 1회
        /// 흘리고, Assert 측 반환값: (decision 발사 결과, view overlay 닫힘
        /// 여부).
        async fn run_case(event: KeyEvent) -> (Option<PermissionDecision>, bool) {
            let state = Arc::new(Mutex::new(PermissionState::default()));
            {
                let mut s = state.lock().await;
                s.pending = Some(PendingRequest {
                    tool_name: "echo".to_string(),
                    args_preview: "{}".to_string(),
                    decision: None,
                });
            }
            let decision_signal = Notify::new();
            let mut view = ViewState {
                pending_permission: Some(PendingPermission {
                    tool_name: "echo".into(),
                    args_preview: "{}".into(),
                }),
                ..Default::default()
            };

            handle_permission_key(event, &state, &decision_signal, &mut view).await;

            let decision_taken = state
                .lock()
                .await
                .pending
                .as_mut()
                .and_then(|p| p.decision.take());
            let view_cleared = view.pending_permission.is_none();
            (decision_taken, view_cleared)
        }

        // ─── 제시 키 — 결정 발사 + overlay 닫힘 ───

        #[tokio::test]
        async fn y_plain_press_allows_once() {
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(Some(PermissionDecision::AllowOnce), decision);
            assert!(cleared);
        }

        #[tokio::test]
        async fn y_shift_press_allows_once() {
            // 대문자 `Y` — shift 결합도 사용자 의도 정합으로 허용.
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::SHIFT,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(Some(PermissionDecision::AllowOnce), decision);
            assert!(cleared);
        }

        #[tokio::test]
        async fn n_plain_press_denies() {
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('n'),
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(Some(PermissionDecision::Deny), decision);
            assert!(cleared);
        }

        #[tokio::test]
        async fn a_plain_press_allows_always() {
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(Some(PermissionDecision::AllowAlways), decision);
            assert!(cleared);
        }

        #[tokio::test]
        async fn esc_press_denies() {
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Esc,
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(Some(PermissionDecision::Deny), decision);
            assert!(cleared);
        }

        // ─── 부산물 / 비-제시 키 — 무동작 (overlay 유지) ───

        #[tokio::test]
        async fn enter_press_ignored() {
            // paste 의 raw `\r`/`\n` 이 `Enter` 로 변환된 부산물 — overlay 가
            // 사용자의 명시 `y` 입력 전까지 유지.
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(None, decision);
            assert!(!cleared);
        }

        #[tokio::test]
        async fn y_ctrl_press_ignored() {
            // Ctrl+y 같은 modifier 결합 — 사용자 의도된 `y` 입력 아님.
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::CONTROL,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(None, decision);
            assert!(!cleared);
        }

        #[tokio::test]
        async fn y_alt_press_ignored() {
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::ALT,
                KeyEventKind::Press,
            ))
            .await;
            assert_eq!(None, decision);
            assert!(!cleared);
        }

        #[tokio::test]
        async fn y_release_ignored() {
            // enhanced keyboard mode 의 release event — 사용자의 push 시점이
            // 아닌 release 시점 부산물.
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ))
            .await;
            assert_eq!(None, decision);
            assert!(!cleared);
        }

        #[tokio::test]
        async fn y_repeat_ignored() {
            // key auto-repeat — 의도된 단일 입력 아님.
            let (decision, cleared) = run_case(make_key_event(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            ))
            .await;
            assert_eq!(None, decision);
            assert!(!cleared);
        }
    }
}
