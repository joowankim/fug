//! ratatui 기반 frame 조립 — *읽기 전용 view*. state mutation 0.
//!
//! FUG-147 — borderless 3-split layout:
//! 1. **history** — User(`you`) / Assistant(`ai`) / 인라인 ToolCall(`⎿`) /
//!    Notice + streaming partial. border 없음.
//! 2. **input** (or **permission**) — `> ` prompt + single-line input,
//!    pending_permission 있으면 prompt 로 교체.
//! 3. **status** — row 0 separator(`─`), row 1 합성 status line.
//!
//! 영역 구분은 border 가 아니라 *여백 + status 위 separator 1 line*. 시각 검증은
//! *수동* (색 / 한글 정렬 / 정적 `…`). 단위 테스트는 *render 함수 호출 자체 panic
//! 안 함* + Buffer 핵심 자리.

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

use crate::app::chat::slash_entries::SlashEntry;
use crate::app::chat::tui::input::{InputArea, InputSegment, paste_placeholder};
use crate::app::chat::tui::state::{
    NoticeKind, PendingPermission, PopupKind, RenderedMessage, ToolCallStatus, ViewState,
};

/// input prompt — 2-space margin + `> `. 4 visible cell. cursor 좌표 보정 자리.
const INPUT_PROMPT: &str = "  > ";
/// 멀티라인 입력의 *연속 줄* left pad — prompt 폭과 동일(cursor 보정 uniform).
const INPUT_PAD: &str = "    ";
/// `INPUT_PROMPT` 의 cell 폭 (ASCII 4).
const INPUT_PROMPT_WIDTH: u16 = 4;
/// 인라인 ToolCall 의 좌측 들여쓰기 — role 라벨 뒤 본문 시작 col(7) 정합.
const TOOL_INDENT: &str = "       ";
/// FUG-148 — input 영역 최소 height (prompt + 여백). 가변 최대는 터미널 1/3.
const INPUT_MIN_HEIGHT: u16 = 3;
/// FUG-149 — autocomplete popup 의 최대 표시 entry 행 수(초과 시 selected 중심 스크롤).
const MAX_AUTOCOMPLETE_ROWS: usize = 8;
/// FUG-150 — 빈 input 자리 placeholder hint. `/` 명령 + Shift+Enter 줄바꿈 발견성.
const EMPTY_HINT: &str = "Type / for commands or message · Shift+Enter for newline";

/// FUG-81 — render 가 *직전 frame 자리* 측정한 layout 정보. 호출자 (event_loop)
/// 가 `state.set_layout_metrics(metrics.viewport_height, metrics.total_lines)` 로
/// 다음 frame 의 PageUp/Down step + offset clamp 자리 입력.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LayoutMetrics {
    /// history paragraph 의 viewport height (border 없음 — area.height 그대로).
    pub viewport_height: u16,
    /// history paragraph 의 총 line 수 (논리 line 기준, wrap 전).
    pub total_lines: u16,
}

/// 한 frame 그리기 — `state` 와 `input` 의 *읽기 전용 view*. `LayoutMetrics`
/// 반환으로 *render 측 측정값* 을 호출자에게 전달 (state mutation 책임 분리).
pub fn render(frame: &mut Frame, state: &ViewState, input: &InputArea) -> LayoutMetrics {
    let area = frame.area();
    // FUG-148 — input 영역 height 가변: content 표시 행 수를 [min, 터미널/3] clamp.
    // permission prompt 표시 중엔 고정 min(3 line 안 충분).
    let input_height = input_area_height(area, input, state.pending_permission.is_some());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),                  // history
            Constraint::Length(input_height),    // input / permission prompt
            Constraint::Length(2),               // status: row0 separator, row1 text
        ])
        .split(area);

    let metrics = render_history(frame, chunks[0], state);
    match &state.pending_permission {
        Some(p) => render_permission_prompt(frame, chunks[1], p),
        None => render_input(frame, chunks[1], input),
    }
    render_status(frame, chunks[2], &state.status);
    // FUG-148/149 — popup overlay. PasteExpand 는 중앙 모달, SlashAutocomplete 는
    // input(chunks[1]) 바로 위 anchored. 읽기 전용.
    if let Some(popup) = &state.popup {
        render_popup_overlay(frame, area, chunks[1], popup);
    }
    metrics
}

/// FUG-148 (D8) — input 영역 height = content 표시 행 수를 `[INPUT_MIN_HEIGHT,
/// 터미널 행/3]` 로 clamp. 터미널이 작아 `행/3 < min` 이면 min 우선(`.max`).
/// permission prompt 표시 중엔 항상 min(prompt 3 line 정합).
fn input_area_height(area: Rect, input: &InputArea, permission: bool) -> u16 {
    if permission {
        return INPUT_MIN_HEIGHT;
    }
    let content_width = area.width.saturating_sub(INPUT_PROMPT_WIDTH);
    let rows = input.display_rows(content_width);
    let max = (area.height / 3).max(INPUT_MIN_HEIGHT);
    rows.clamp(INPUT_MIN_HEIGHT, max)
}

fn render_history(frame: &mut Frame, area: Rect, state: &ViewState) -> LayoutMetrics {
    let mut lines = Vec::with_capacity(state.history.len() * 2 + 2);
    for msg in &state.history {
        lines.extend(message_lines(msg));
    }
    if let Some(partial) = &state.active_partial {
        lines.extend(message_lines(partial));
    }
    // border 없음 — area.height 가 그대로 viewport.
    let viewport_height = area.height;
    let total_lines = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let para = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .scroll((state.scroll.effective_top(), 0));
    frame.render_widget(para, area);
    LayoutMetrics {
        viewport_height,
        total_lines,
    }
}

fn message_lines(msg: &RenderedMessage) -> Vec<Line<'_>> {
    match msg {
        // turn 간 간격은 *leading* blank — ToolCall 은 leading blank 부재라
        // 직전 Assistant 아래 tight 하게 붙는다 (인라인 자식 시각 정합).
        RenderedMessage::User(text) => vec![Line::from(""), role_line("you", Color::Cyan, text)],
        RenderedMessage::Assistant { text, thinking } => {
            let mut lines = vec![Line::from("")];
            if let Some(t) = thinking {
                lines.push(Line::from(Span::styled(
                    format!("{TOOL_INDENT}[thinking] {t}"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            lines.push(role_line("ai", Color::Green, text));
            lines
        }
        RenderedMessage::ToolCall {
            name,
            args_preview,
            status,
            summary,
            ..
        } => vec![tool_line(name, args_preview, *status, summary.as_deref())],
        RenderedMessage::Notice { kind, text } => {
            // FUG-86 — kernel Stop 분류를 빨강/노랑 + ⚠ prefix 로 표시.
            // 색맹 사용자 자리 *prefix + 색 동시 표시* 로 식별 보완.
            let color = match kind {
                NoticeKind::Error => Color::Red,
                NoticeKind::Warning => Color::Yellow,
            };
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  ⚠ {text}"),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )),
            ]
        }
    }
}

/// User / Assistant 의 role line — 2-space margin + 5칸 role 라벨(색·bold) + 본문.
/// 본문 시작 col 7 — `TOOL_INDENT` 와 정합.
fn role_line<'a>(label: &'static str, color: Color, text: &'a str) -> Line<'a> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled(
            format!("{label:<3}"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::raw(text),
    ])
}

/// 인라인 ToolCall line — `       ⎿ {name}  {args}  {icon} {summary}`.
/// 정적 표시 (spinner 애니메이션은 별 PR).
fn tool_line<'a>(
    name: &'a str,
    args: &'a str,
    status: ToolCallStatus,
    summary: Option<&'a str>,
) -> Line<'a> {
    let (icon, icon_color) = match status {
        ToolCallStatus::Running => ("…", Color::Yellow),
        ToolCallStatus::Done => ("✓", Color::Green),
        ToolCallStatus::Error => ("✗", Color::Red),
    };
    let mut spans = vec![
        Span::raw(TOOL_INDENT),
        Span::styled("⎿ ", Style::default().fg(Color::DarkGray)),
        Span::styled(name, Style::default().fg(Color::Blue)),
        Span::raw("  "),
        Span::styled(args, Style::default().fg(Color::DarkGray)),
        Span::raw("  "),
        Span::styled(icon, Style::default().fg(icon_color)),
    ];
    if let Some(s) = summary {
        let summary_color = if matches!(status, ToolCallStatus::Error) {
            Color::Red
        } else {
            Color::DarkGray
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(s, Style::default().fg(summary_color)));
    }
    Line::from(spans)
}

fn render_input(frame: &mut Frame, area: Rect, input: &InputArea) {
    // FUG-148 — segment → multi-line Lines. 첫 줄 prompt, 연속 줄 pad(4) — cursor
    // 보정이 모든 행에서 uniform(area.x + prompt_width + col)이 되도록.
    let para = Paragraph::new(Text::from(input_lines(input))).wrap(Wrap { trim: false });
    frame.render_widget(para, area);
    // FUG-100/147/148 — cursor 좌표. content 폭 = area.width - prompt 폭. cursor =
    // (area.x + prompt_width + col, area.y + row). 모든 행 pad 동일이라 uniform.
    let content_width = area.width.saturating_sub(INPUT_PROMPT_WIDTH);
    let (row, col) = input.cursor_position(content_width);
    let cursor_x = area.x.saturating_add(INPUT_PROMPT_WIDTH).saturating_add(col);
    let cursor_y = area.y.saturating_add(row);
    frame.set_cursor_position((cursor_x, cursor_y));
}

/// FUG-148 — input segment 들을 표시 Line 들로. Text 는 `\n` 으로 줄 분할, Paste
/// 는 placeholder span(dim). 첫 줄 prompt(`  > `), 연속 줄 pad(`    `).
fn input_lines(input: &InputArea) -> Vec<Line<'static>> {
    let dim = Style::default().fg(Color::DarkGray);
    // FUG-150 — 빈 input 자리는 placeholder hint 한 줄. cursor(content col0) 와
    // 겹치지 않게 앞 1칸 공백 후 회색 안내. 타이핑 즉시 is_empty()==false → 사라짐.
    if input.is_empty() {
        return vec![Line::from(vec![
            Span::styled(INPUT_PROMPT, dim),
            Span::styled(format!(" {EMPTY_HINT}"), dim),
        ])];
    }
    // 줄별 span 누적 — Text 의 `\n` 에서 새 줄 시작, Paste 는 현재 줄에 placeholder.
    let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    for seg in input.segments() {
        match seg {
            InputSegment::Text(s) => {
                for (j, part) in s.split('\n').enumerate() {
                    if j > 0 {
                        rows.push(Vec::new());
                    }
                    if !part.is_empty() {
                        rows.last_mut()
                            .expect("row present")
                            .push(Span::raw(part.to_string()));
                    }
                }
            }
            InputSegment::Paste { lines, .. } => {
                rows.last_mut()
                    .expect("row present")
                    .push(Span::styled(paste_placeholder(*lines), dim));
            }
        }
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, mut spans)| {
            let prefix = if i == 0 { INPUT_PROMPT } else { INPUT_PAD };
            let mut line = vec![Span::styled(prefix, dim)];
            line.append(&mut spans);
            Line::from(line)
        })
        .collect()
}

/// FUG-148 (D9) — 중앙 모달 popup 의 *재사용 가능한 widget*. PasteExpand 가 첫
/// 소비자, PR2 autocomplete 가 동일 helper 에 다른 title/body 전달. 80% × 80%
/// 중앙, 테두리 + top title + bottom `Esc to close` hint. body 는 영역에 clip
/// (scroll 은 별 task, D10).
fn render_popup(frame: &mut Frame, full_area: Rect, title: &str, body: Vec<Line<'static>>) {
    let area = centered_rect(full_area, 80, 80);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(" Esc to close ").right_aligned());
    let para = Paragraph::new(Text::from(body))
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(para, area);
}

/// FUG-148/149 — popup 종류별 렌더. PasteExpand 는 중앙 모달(`render_popup`),
/// SlashAutocomplete 는 input 위 anchored list(`render_autocomplete_popup`).
fn render_popup_overlay(frame: &mut Frame, full_area: Rect, input_area: Rect, popup: &PopupKind) {
    match popup {
        PopupKind::PasteExpand { content } => {
            let n = content.lines().count();
            let title = format!("Pasted content ({n} lines)");
            let body: Vec<Line<'static>> = content
                .lines()
                .map(|l| Line::from(l.to_string()))
                .collect();
            render_popup(frame, full_area, &title, body);
        }
        PopupKind::SlashAutocomplete {
            entries, selected, ..
        } => render_autocomplete_popup(frame, input_area, entries, *selected),
    }
}

/// FUG-149 — slash autocomplete list popup — `input_area` *바로 위* anchored,
/// input 폭, 최대 [`MAX_AUTOCOMPLETE_ROWS`] entry(초과 시 selected 중심 윈도우) +
/// 하단 nav hint. selected 줄은 반전 highlight, hint 는 폭 50% 초과 시 `…` truncate.
fn render_autocomplete_popup(
    frame: &mut Frame,
    input_area: Rect,
    entries: &[SlashEntry],
    selected: usize,
) {
    let visible = entries.len().min(MAX_AUTOCOMPLETE_ROWS);
    let start = selected
        .saturating_sub(MAX_AUTOCOMPLETE_ROWS - 1)
        .min(entries.len().saturating_sub(visible));
    let height = u16::try_from(visible + 3).unwrap_or(u16::MAX); // entries + hint + 2 border
    let width = input_area.width;
    let area = Rect {
        x: input_area.x,
        y: input_area.y.saturating_sub(height),
        width,
        height,
    };
    let hint_cap = (width.saturating_sub(2) / 2) as usize;
    let mut body: Vec<Line<'static>> = entries[start..start + visible]
        .iter()
        .enumerate()
        .map(|(row, entry)| autocomplete_row(entry, start + row == selected, hint_cap))
        .collect();
    body.push(Line::from(Span::styled(
        " ↑↓ navigate · Tab/Enter select · Esc close ",
        Style::default().fg(Color::DarkGray),
    )));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(Text::from(body)).block(block), area);
}

/// FUG-149 — autocomplete 한 줄 — `trigger  hint`. selected 면 반전. hint 는
/// `hint_cap` 초과 시 `…` truncate.
fn autocomplete_row(entry: &SlashEntry, selected: bool, hint_cap: usize) -> Line<'static> {
    let hint = truncate_hint(&entry.hint, hint_cap);
    let text = if hint.is_empty() {
        format!("  {}", entry.trigger)
    } else {
        format!("  {}  {}", entry.trigger, hint)
    };
    let style = if selected {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    Line::from(Span::styled(text, style))
}

/// FUG-149 — hint 를 `cap` char 로 제한 — 초과 시 마지막을 `…` 로.
fn truncate_hint(hint: &str, cap: usize) -> String {
    if hint.chars().count() <= cap {
        return hint.to_string();
    }
    if cap == 0 {
        return String::new();
    }
    let kept: String = hint.chars().take(cap - 1).collect();
    format!("{kept}…")
}

/// 중앙 정렬 Rect — `full_area` 의 `pct_x` × `pct_y` %.
fn centered_rect(full_area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = full_area.width * pct_x / 100;
    let h = full_area.height * pct_y / 100;
    Rect {
        x: full_area.x + (full_area.width.saturating_sub(w)) / 2,
        y: full_area.y + (full_area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

fn render_permission_prompt(frame: &mut Frame, area: Rect, prompt: &PendingPermission) {
    let lines = vec![
        Line::from(Span::styled(
            "  ⚠ Permission Required",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(
                "  Allow tool '{}' to run? [y]es / [n]o / [a]lways",
                prompt.tool_name
            ),
            Style::default().fg(Color::Yellow),
        )),
        Line::from(Span::styled(
            format!("  {}", prompt.args_preview),
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(para, area);
}

fn render_status(frame: &mut Frame, area: Rect, status: &str) {
    // row 0 = separator(얇은 rule), row 1 = 합성 status text. border 대체.
    let separator = "─".repeat(area.width as usize);
    let lines = vec![
        Line::from(Span::styled(
            separator,
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(status, Style::default().fg(Color::DarkGray))),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;
    use crate::app::chat::tui::state::{RenderedMessage, ToolCallStatus};

    fn buf_to_string(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(""));
            }
            out.push('\n');
        }
        out
    }

    fn render_to_string(state: &ViewState) -> String {
        render_with_input(state, &InputArea::new())
    }

    fn render_with_input(state: &ViewState, input: &InputArea) -> String {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal init");
        terminal
            .draw(|f| {
                render(f, state, input);
            })
            .expect("draw OK");
        buf_to_string(&terminal.backend().buffer().clone())
    }

    /// 입력 height 측정만 필요한 테스트용 — LayoutMetrics 의 viewport_height 로
    /// input 영역 height 역산(history = 24 - input - 2). input_height = 22 - viewport.
    fn metrics_for_input(input: &InputArea) -> LayoutMetrics {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal init");
        let state = ViewState::default();
        let mut metrics = LayoutMetrics::default();
        terminal
            .draw(|f| {
                metrics = render(f, &state, input);
            })
            .expect("draw OK");
        metrics
    }

    #[test]
    fn render_empty_state_does_not_panic_and_has_no_box_borders() {
        // FUG-147 — borderless. 어떤 영역에도 box-drawing 수직/모서리 char 부재.
        let state = ViewState::default();
        let text = render_to_string(&state);

        assert!(!text.contains('│'), "vertical border present");
        assert!(!text.contains('┌'), "corner border present");
        assert!(!text.contains('└'), "corner border present");
        // status separator(수평 rule)는 의도된 자리 — 존재.
        assert!(text.contains('─'), "status separator missing");
    }

    #[test]
    fn render_permission_prompt_replaces_input_pane() {
        // arrange
        let state = ViewState {
            pending_permission: Some(PendingPermission {
                tool_name: "echo".into(),
                args_preview: r#"{"text":"hi"}"#.into(),
            }),
            ..Default::default()
        };

        // act
        let text = render_to_string(&state);

        // assert — Permission 안내 + tool 이름. prompt 가 input 자리 교체.
        assert!(text.contains("Permission Required"));
        assert!(text.contains("Allow tool 'echo'"));
    }

    #[test]
    fn render_shows_role_labels_and_inline_toolcall() {
        // FUG-147 (QA12/13) — you/ai 라벨 + 인라인 ⎿ ToolCall.
        let state = ViewState {
            history: vec![
                RenderedMessage::User("hello".into()),
                RenderedMessage::Assistant {
                    text: "checking".into(),
                    thinking: None,
                },
                RenderedMessage::ToolCall {
                    call_id: fug_types::ToolCallId("c1".into()),
                    name: "bash".into(),
                    args_preview: "cargo build".into(),
                    status: ToolCallStatus::Done,
                    summary: Some("32 lines".into()),
                },
            ],
            ..Default::default()
        };

        // act
        let text = render_to_string(&state);

        // assert
        assert!(text.contains("you"), "user role label missing");
        assert!(text.contains("ai"), "assistant role label missing");
        assert!(text.contains("⎿"), "tool child marker missing");
        assert!(text.contains("bash"), "tool name missing");
        assert!(text.contains("cargo build"), "tool args missing");
        assert!(text.contains("32 lines"), "tool summary missing");
    }

    #[test]
    fn render_shows_input_prompt() {
        // FUG-147 — borderless input 에 `> ` prompt.
        let state = ViewState::default();
        let text = render_to_string(&state);
        assert!(text.contains('>'), "input prompt missing");
    }

    // FUG-81/147 — render 반환 LayoutMetrics 가 history viewport (border 없음 —
    // area.height 그대로) + total lines (state.history + active_partial 의 logical
    // line 수) 정합.

    #[test]
    fn render_returns_layout_metrics_without_border_subtraction() {
        // arrange — terminal height 24, layout: history Min(1) + input 3 +
        // status 2 = 5 고정 + history 가 나머지. history.height = 24 - 5 = 19.
        // border 없음 → viewport_height = 19 (기존 12 → 19).
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal init");
        let state = ViewState::default();
        let input = InputArea::new();

        // act
        let mut metrics = LayoutMetrics::default();
        terminal
            .draw(|f| {
                metrics = render(f, &state, &input);
            })
            .expect("draw OK");

        // assert
        assert_eq!(19, metrics.viewport_height);
        assert_eq!(0, metrics.total_lines);
    }

    #[test]
    fn render_returns_total_lines_matching_history_logical_lines() {
        // arrange — User 1 + Assistant 1. message_lines 의 각 변종 (leading blank):
        // User → 2 lines (blank + line), Assistant (thinking 없음) → 2 lines. 총 4.
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal init");
        let state = ViewState {
            history: vec![
                RenderedMessage::User("hi".into()),
                RenderedMessage::Assistant {
                    text: "hello".into(),
                    thinking: None,
                },
            ],
            ..Default::default()
        };
        let input = InputArea::new();

        // act
        let mut metrics = LayoutMetrics::default();
        terminal
            .draw(|f| {
                metrics = render(f, &state, &input);
            })
            .expect("draw OK");

        // assert — 2 메시지 × 2 lines = 4.
        assert_eq!(4, metrics.total_lines);
    }

    // ─── FUG-148: placeholder / 가변 height / popup ──────────────────────

    #[test]
    fn render_shows_paste_placeholder() {
        // FUG-148 QA17 — Paste segment → `[Pasted N lines · …]`.
        let mut input = InputArea::new();
        input.insert_paste("x\n".repeat(10));
        let state = ViewState::default();

        let text = render_with_input(&state, &input);

        assert!(text.contains("Pasted 10 lines"), "placeholder missing");
        assert!(text.contains("Ctrl+E to expand"), "expand hint missing");
    }

    // ─── FUG-150: placeholder hint ───────────────────────────────────────

    #[test]
    fn empty_input_shows_placeholder_hint() {
        // FUG-150 QA15 — 빈 input 자리에 회색 안내 한 줄.
        let text = render_with_input(&ViewState::default(), &InputArea::new());

        assert!(
            text.contains("Type / for commands"),
            "empty input must show placeholder hint"
        );
    }

    #[test]
    fn typing_hides_placeholder_hint() {
        // FUG-150 QA16 — 텍스트 입력 후 hint 사라짐.
        let mut input = InputArea::new();
        input.insert_str("hello");

        let text = render_with_input(&ViewState::default(), &input);

        assert!(
            !text.contains("Type / for commands"),
            "hint must disappear once input is non-empty"
        );
    }

    #[test]
    fn empty_input_keeps_min_height_and_viewport_19() {
        // FUG-148 QA18 — 빈 입력 → input height min(3) → history viewport 19.
        let metrics = metrics_for_input(&InputArea::new());
        assert_eq!(19, metrics.viewport_height);
    }

    #[test]
    fn tall_input_grows_height_clamped_to_terminal_third() {
        // FUG-148 QA18 — 긴 입력(31 rows)이면 input height 가 터미널/3(8)로 clamp →
        // viewport = 24 - 8 - 2 = 14.
        let mut input = InputArea::new();
        input.insert_str(&"x\n".repeat(30)); // 30 newline → 31 표시 행
        let metrics = metrics_for_input(&input);
        assert_eq!(14, metrics.viewport_height);
    }

    #[test]
    fn render_popup_overlay_shows_title_content_and_hint() {
        // FUG-148 QA19 — popup Some → 테두리 + title + content + Esc hint.
        let state = ViewState {
            popup: Some(PopupKind::PasteExpand {
                content: "use anyhow::Result;\nfn main() {}".into(),
            }),
            ..Default::default()
        };

        let text = render_to_string(&state);

        assert!(text.contains("Pasted content (2 lines)"), "popup title missing");
        assert!(text.contains("use anyhow::Result;"), "popup content missing");
        assert!(text.contains("Esc to close"), "close hint missing");
        assert!(text.contains('│'), "popup border missing");
    }

    // ─── FUG-149: slash autocomplete popup ──────────────────────────

    fn entry(trigger: &str, hint: &str) -> SlashEntry {
        SlashEntry {
            trigger: trigger.to_string(),
            hint: hint.to_string(),
        }
    }

    fn autocomplete_view(entries: Vec<SlashEntry>, selected: usize) -> ViewState {
        ViewState {
            popup: Some(PopupKind::SlashAutocomplete {
                entries,
                selected,
                query: "/".to_string(),
            }),
            ..Default::default()
        }
    }

    /// buffer 안 REVERSED modifier cell 존재 여부 — selected 줄 highlight 검증.
    fn has_reversed_cell(state: &ViewState) -> bool {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal init");
        terminal
            .draw(|f| {
                render(f, state, &InputArea::new());
            })
            .expect("draw OK");
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height).any(|y| {
            (0..buf.area.width).any(|x| {
                buf.cell((x, y))
                    .is_some_and(|cell| cell.modifier.contains(Modifier::REVERSED))
            })
        })
    }

    #[test]
    fn autocomplete_popup_shows_entries_hint_and_highlights_selected() {
        // QA18 — trigger·hint 포함 + selected 줄 반전 + 하단 nav hint.
        // arrange — selected = 1(/help).
        let state = autocomplete_view(
            vec![entry("/quit", "exit now"), entry("/help", "show help")],
            1,
        );

        // act
        let text = render_to_string(&state);

        // assert
        assert!(text.contains("/quit"), "trigger 표시");
        assert!(text.contains("show help"), "hint 표시");
        assert!(text.contains("Tab/Enter select"), "하단 nav hint");
        assert!(has_reversed_cell(&state), "selected 줄 반전 highlight");
    }

    #[test]
    fn autocomplete_popup_caps_visible_rows_at_eight() {
        // QA18 — entries 12개, selected 0 → 앞 8개(s00..s07)만, s08·s11 미표시.
        // arrange
        let entries: Vec<SlashEntry> = (0..12)
            .map(|index| entry(&format!("/skill:s{index:02}"), ""))
            .collect();
        let state = autocomplete_view(entries, 0);

        // act
        let text = render_to_string(&state);

        // assert — 윈도우 [0..8].
        assert!(text.contains("s00"), "윈도우 시작 표시");
        assert!(text.contains("s07"), "8번째(idx7) 표시");
        assert!(!text.contains("s08"), "9번째(idx8) 미표시");
        assert!(!text.contains("s11"), "마지막 미표시");
    }

    #[test]
    fn autocomplete_popup_truncates_long_hint() {
        // QA19 — popup 폭 50% 초과 hint → `…` truncate(뒷부분 미표시), 짧은 건 원형.
        // arrange — 80폭 → hint_cap≈39. 80자 hint.
        let long_hint =
            "this is a very long description that definitely exceeds half the popup width limit";
        let state = autocomplete_view(vec![entry("/skill:x", long_hint)], 0);

        // act
        let text = render_to_string(&state);

        // assert
        assert!(text.contains('…'), "긴 hint 는 … 로 truncate");
        assert!(!text.contains("popup width limit"), "잘린 뒷부분 미표시");
    }
}
