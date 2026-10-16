//! TUI 모듈군 — render-only state + input + rendering + terminal entry.
//!
//! `state` 가 *순수 mutation* — `ChatEvent` → `ViewState` 변경 함수. `render`
//! 는 *읽기 전용 view* — ratatui frame 조립. `input` 은 `KeyEvent` →
//! `InputAction`. 본 `mod.rs` 가 *terminal entry* (`Tui` struct) — crossterm
//! raw mode setup/teardown + EventStream + draw.

pub mod input;
pub mod render;
pub mod state;

use std::io::{Stdout, stdout};

use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
        EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures::stream::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend};

use self::input::InputArea;
use self::render::LayoutMetrics;
use self::state::ViewState;
use crate::error::Result;

/// fug 의 terminal entry — crossterm raw mode + alternate screen +
/// ratatui Terminal + EventStream + mouse capture.
///
/// `Drop` guard 가 raw mode teardown + alternate screen exit + mouse capture
/// disable 보장 → panic 시에도 terminal 복원.
///
/// FUG-81 — `EnableMouseCapture` 활성화. 부수효과: 터미널 native text drag
/// selection 이 chat-cli 안 *capture 됨*. 사용자 측 *shift 누르고 drag* 로
/// 회피 (iTerm2 / Terminal.app / kitty 정합).
///
/// FUG-148 — `EnableBracketedPaste` 로 paste 를 `Event::Paste(String)` 통째 수신
/// (placeholder 화 판정). `DISAMBIGUATE_ESCAPE_CODES` enhancement push 로 지원
/// 터미널에서 Shift+Enter 를 일반 Enter 와 구분(줄바꿈). 미지원 터미널은 push 가
/// no-op 으로 무시되어 *graceful degrade* (Shift+Enter = Enter = 제출).
pub struct Tui {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    events: EventStream,
}

impl Tui {
    /// terminal raw mode + alternate screen + mouse capture + bracketed paste +
    /// keyboard enhancement 진입. non-tty 환경 시 `Err` (`AppError::Io`).
    pub fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut out = stdout();
        execute!(
            out,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        // FUG-148 — Shift+Enter 구분용. 미지원 터미널은 무시(degrade) → 실패 silent.
        let _ = execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        let backend = CrosstermBackend::new(out);
        let terminal = Terminal::new(backend)?;
        Ok(Self {
            terminal,
            events: EventStream::new(),
        })
    }

    /// 한 frame draw — `state` + `input` 의 *읽기 전용 view*. 반환되는
    /// `LayoutMetrics` 는 *직전 frame 의* history viewport / total lines —
    /// run.rs 가 `state.set_layout_metrics(...)` 호출 시 PageUp/Down step
    /// + offset clamp 자리 입력.
    pub fn draw(&mut self, state: &ViewState, input: &InputArea) -> Result<LayoutMetrics> {
        let mut metrics = LayoutMetrics::default();
        self.terminal.draw(|f| {
            metrics = render::render(f, state, input);
        })?;
        Ok(metrics)
    }

    /// 다음 crossterm event 대기 — `tokio::select!` branch 자리.
    ///
    /// 반환 `None` = stream 종료 (stdin closed) 또는 transient error. 호출
    /// 측이 *graceful exit* 결정.
    pub async fn next_event(&mut self) -> Option<Event> {
        loop {
            match self.events.next().await? {
                Ok(ev) => return Some(ev),
                // transient error (e.g., stdin interrupt during read) — 다음
                // event 로 진행. 영구 에러는 stream 자체가 None 으로 종료.
                Err(_) => continue,
            }
        }
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        // FUG-148 — enhancement pop 먼저(push 역순), 이어서 paste/mouse/screen 복원.
        let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        let _ = execute!(
            stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            DisableBracketedPaste
        );
    }
}
