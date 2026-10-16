//! `InputArea` — multi-line segment 기반 입력 + paste placeholder + 입력 history.
//!
//! FUG-148 — 입력 버퍼를 `String` → `Vec<InputSegment>` 로 재설계.
//! `Text` segment 는 사용자 타이핑(`\n` 포함 multi-line), `Paste` segment 는
//! threshold 초과 paste 의 *placeholder*. `segments` 는 `Text (Paste Text)*` 로
//! 정규화(교대 invariant) — cursor 는 항상 Text segment 안에 위치(Paste 내부
//! 모호함 제거). submit 시 `flatten` 으로 placeholder 를 실제 content 로 치환.
//!
//! cursor 좌표(`cursor_position`)는 segment·multi-line·CJK width 정합(FUG-100).
//! Shift+Enter = 줄바꿈, Enter = 제출. Up/Down 은 single-line 이면 history,
//! multi-line 이면 논리 줄 vertical 이동(경계에서 history fall-through, FUG-148 D2b).

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_width::UnicodeWidthChar;

pub mod history;

use self::history::History;

/// 사용자 KeyEvent 가 만드는 논리 액션.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputAction {
    /// Enter 키 — flatten 된 입력 제출. `String` = trimmed 전 원본.
    Submit(String),
    /// buffer 변경 (char insert / delete / cursor 이동 / history 이동 / newline).
    Edit,
    /// Ctrl-C 또는 Esc — cancel 신호 (app 측이 quit 또는 prompt 종료 결정).
    Cancel,
    /// FUG-147 — buffer 비어 있을 때 `?` 키. 도움말 표시 (`/help` 동형).
    Help,
    /// FUG-148 — `Ctrl+E` (cursor 인접 Paste 존재). 그 paste 를 popup 으로 expand.
    ExpandPaste {
        /// expand 대상 Paste segment 의 id.
        id: u32,
    },
    /// FUG-81 — PageUp 키. 대화 영역 1 viewport 위로 스크롤.
    ScrollPageUp,
    /// FUG-81 — PageDown 키. 대화 영역 1 viewport 아래로 스크롤.
    ScrollPageDown,
    /// FUG-100 — Ctrl+u. 대화 영역 1/2 viewport 위로 스크롤 (vim half-page).
    ScrollHalfPageUp,
    /// FUG-100 — Ctrl+d. 대화 영역 1/2 viewport 아래로 스크롤 (vim half-page).
    ScrollHalfPageDown,
    /// FUG-100 — buffer 비어 있을 때 'g' 키. 대화 영역 맨 위로 점프.
    ScrollToTop,
    /// FUG-100 — buffer 비어 있을 때 'G' 키. 대화 영역 맨 아래로 점프.
    ScrollToBottom,
    /// 처리 안 된 키 — 무시.
    Ignore,
}

/// 입력 버퍼의 한 조각 (FUG-148).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputSegment {
    /// 사용자 타이핑 텍스트 — `\n` 포함 가능(multi-line).
    Text(String),
    /// threshold 초과 paste — placeholder 로 표시, submit 시 `content` 로 flatten.
    Paste {
        /// 다중 placeholder 구분 + ExpandPaste 매칭용 sequential id.
        id: u32,
        /// 원본 paste 전체 — flatten / expand popup 에 사용.
        content: String,
        /// placeholder 표시용 줄 수 (`content.lines().count()`).
        lines: u32,
    },
}

/// 입력 cursor — segment 안 위치 (FUG-148).
///
/// `segment_idx` 는 *항상 Text segment* (교대 invariant). `byte_offset` 은 그 Text
/// 안 byte index (char 경계, UTF-8 safe).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    /// `segments` 안 index — 항상 Text segment(짝수 idx).
    pub segment_idx: usize,
    /// Text segment 안 byte offset.
    pub byte_offset: usize,
}

/// multi-line segment 입력 버퍼 + 입력 history.
#[derive(Debug)]
pub struct InputArea {
    /// `Text (Paste Text)*` 정규형 — 짝수 idx Text, 홀수 idx Paste.
    segments: Vec<InputSegment>,
    cursor: Cursor,
    /// 과거 submit line 들(flatten 문자열) — Up/Down 으로 navigate + 디스크 영구화.
    history: History,
    /// history 안 현재 위치. `None` = live buffer, `Some(i)` = history[i].
    history_idx: Option<usize>,
    /// 다음 Paste segment 에 발급할 id.
    next_paste_id: u32,
}

impl Default for InputArea {
    fn default() -> Self {
        Self::new()
    }
}

/// FUG-148 — Paste placeholder 표시 문자열. render 와 cursor_position 이 공유.
pub fn paste_placeholder(lines: u32) -> String {
    format!("[Pasted {lines} lines · Ctrl+E to expand]")
}

/// `text` 의 각 char 를 (row, col) 에 누적 — `\n` 줄바꿈 + area_width char-wrap +
/// CJK width(2) 정합. cursor_position 의 segment 순회 공용 helper.
fn advance_cells(text: &str, row: &mut u16, col: &mut u16, area_width: u16) {
    for ch in text.chars() {
        if ch == '\n' {
            *row += 1;
            *col = 0;
            continue;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(0) as u16;
        if w == 0 {
            continue;
        }
        if *col + w > area_width {
            *row += 1;
            *col = 0;
        }
        *col += w;
    }
}

impl InputArea {
    /// 빈 input area — `[Text("")]` 단일 segment, cursor origin, 빈 history.
    pub fn new() -> Self {
        Self::with_history(History::default())
    }

    /// FUG-150 — 디스크에서 로드한 history 로 시작하는 input area. `new()` 는
    /// 빈 history 로 본 생성자에 위임.
    pub fn with_history(history: History) -> Self {
        Self {
            segments: vec![InputSegment::Text(String::new())],
            cursor: Cursor::default(),
            history,
            history_idx: None,
            next_paste_id: 0,
        }
    }

    /// 현재 segment 들 — render layer 가 사용.
    pub fn segments(&self) -> &[InputSegment] {
        &self.segments
    }

    /// 현재 cursor 위치.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// 과거 submit line — 디버그 / render 보조.
    pub fn history(&self) -> &[String] {
        self.history.lines()
    }

    /// FUG-150 — 현재 history 스냅샷 (clone) — RunLoop 가 디스크 flush 에 사용.
    pub fn history_snapshot(&self) -> History {
        self.history.clone()
    }

    /// 모든 segment 를 *최종 문자열* 로 flatten — placeholder 는 실제 content 로
    /// 치환. submit / 길이 판정 자리.
    pub fn flatten(&self) -> String {
        let mut out = String::new();
        for seg in &self.segments {
            match seg {
                InputSegment::Text(s) => out.push_str(s),
                InputSegment::Paste { content, .. } => out.push_str(content),
            }
        }
        out
    }

    /// 입력이 비었는지 — Text 단일 segment 가 빈 문자열일 때만.
    pub fn is_empty(&self) -> bool {
        self.segments.len() == 1
            && matches!(&self.segments[0], InputSegment::Text(s) if s.is_empty())
    }

    /// 주어진 id 의 Paste content — `ExpandPaste` 처리(event_loop)가 popup 에 사용.
    pub fn paste_content(&self, id: u32) -> Option<&str> {
        self.segments.iter().find_map(|seg| match seg {
            InputSegment::Paste {
                id: pid, content, ..
            } if *pid == id => Some(content.as_str()),
            _ => None,
        })
    }

    /// FUG-149 — cursor 가 속한 줄의 *line-head slash 토큰* — autocomplete popup
    /// trigger. 없으면 `None`.
    ///
    /// segment0(첫 Text)에서 `text[..cursor]` 의 마지막 `\n` 뒤 substring 이 `/` 로
    /// 시작 + whitespace 0 이면 그 substring(=`/sk` 류) 반환. mid-line `/`(앞에 비-
    /// 개행 문자) · trailing space(`/quit `) · paste 뒤(segment_idx≥1) 는 `None`.
    /// 빈 `/` 단독은 `Some("/")` (전체 표시 신호).
    pub fn line_head_slash_query(&self) -> Option<String> {
        if self.cursor.segment_idx != 0 {
            return None;
        }
        let InputSegment::Text(text) = &self.segments[0] else {
            return None;
        };
        let before = &text[..self.cursor.byte_offset];
        let line_start = before.rfind('\n').map_or(0, |idx| idx + 1);
        let current = &before[line_start..];
        let is_slash_token =
            current.starts_with('/') && !current[1..].contains(char::is_whitespace);
        is_slash_token.then(|| current.to_string())
    }

    /// FUG-149 — 현재 line-head slash 토큰(line head `/` ~ 첫 whitespace/줄끝)을
    /// `trigger` 로 교체하고 cursor 를 그 끝으로. 토큰 부재 시 no-op.
    pub fn replace_line_head_slash(&mut self, trigger: &str) {
        if self.cursor.segment_idx != 0 {
            return;
        }
        let InputSegment::Text(text) = &mut self.segments[0] else {
            return;
        };
        let before = &text[..self.cursor.byte_offset];
        let line_start = before.rfind('\n').map_or(0, |idx| idx + 1);
        if !text[line_start..].starts_with('/') {
            return;
        }
        let token_len = text[line_start..]
            .find(char::is_whitespace)
            .unwrap_or(text.len() - line_start);
        text.replace_range(line_start..line_start + token_len, trigger);
        self.cursor = Cursor {
            segment_idx: 0,
            byte_offset: line_start + trigger.len(),
        };
        self.history_idx = None;
    }

    /// FUG-100/148 — cursor 의 (row, col) 좌표 — *content area 0-indexed*.
    ///
    /// `area_width` = content cell 폭. segment 를 cursor 까지 순회하며 Text 는
    /// char-wrap + `\n` 줄바꿈, Paste 는 placeholder 표시 폭만큼 누적. CJK wide
    /// char(width 2) 정합 보존. `area_width == 0` 은 (0, 0).
    ///
    /// **알려진 제약** — ratatui `Wrap { trim: false }` 의 word-wrap 과 본 char-wrap
    /// 이 공백 포함 긴 줄에서 1~2 cell 어긋날 수 있다(FUG-100 부터의 제약).
    pub fn cursor_position(&self, area_width: u16) -> (u16, u16) {
        if area_width == 0 {
            return (0, 0);
        }
        let mut row: u16 = 0;
        let mut col: u16 = 0;
        for (i, seg) in self.segments.iter().enumerate() {
            if i > self.cursor.segment_idx {
                break;
            }
            match seg {
                InputSegment::Text(s) => {
                    let slice = if i == self.cursor.segment_idx {
                        &s[..self.cursor.byte_offset]
                    } else {
                        s.as_str()
                    };
                    advance_cells(slice, &mut row, &mut col, area_width);
                }
                // cursor 는 Paste 내부에 없으므로 i < cursor.segment_idx 일 때만
                // (placeholder 전체 폭) 누적.
                InputSegment::Paste { lines, .. } => {
                    advance_cells(&paste_placeholder(*lines), &mut row, &mut col, area_width);
                }
            }
        }
        (row, col)
    }

    /// FUG-148 — 전체 입력이 차지하는 *표시 행 수*(`\n` + char-wrap + placeholder
    /// 반영, 최소 1). render 가 input 영역 height 가변 계산에 사용(D8).
    pub fn display_rows(&self, area_width: u16) -> u16 {
        if area_width == 0 {
            return 1;
        }
        let mut row: u16 = 0;
        let mut col: u16 = 0;
        for seg in &self.segments {
            match seg {
                InputSegment::Text(s) => advance_cells(s, &mut row, &mut col, area_width),
                InputSegment::Paste { lines, .. } => {
                    advance_cells(&paste_placeholder(*lines), &mut row, &mut col, area_width);
                }
            }
        }
        row + 1
    }

    /// KeyEvent 처리 — `InputAction` 반환 + 내부 state mutation.
    ///
    /// `KeyEventKind::Press` 만 처리 — keyboard enhancement(FUG-148) on 시 도착할
    /// 수 있는 Release/Repeat event 의 중복 처리 차단(FUG-89 permission handler 정합).
    pub fn handle_key(&mut self, key: KeyEvent) -> InputAction {
        if key.kind != KeyEventKind::Press {
            return InputAction::Ignore;
        }
        match (key.code, key.modifiers) {
            (KeyCode::Char('c'), KeyModifiers::CONTROL) | (KeyCode::Esc, _) => InputAction::Cancel,
            // FUG-148 — Shift+Enter = 줄바꿈(enhancement 지원 터미널), Enter = 제출.
            (KeyCode::Enter, m) if m.contains(KeyModifiers::SHIFT) => {
                self.insert_char('\n');
                InputAction::Edit
            }
            (KeyCode::Enter, _) => self.submit(),
            // FUG-148 — Ctrl+E: cursor 인접 Paste expand. 없으면 Ignore.
            (KeyCode::Char('e'), KeyModifiers::CONTROL) => self.expand_adjacent_paste(),
            // FUG-100 — Ctrl+u / Ctrl+d / PageUp/Down 은 대화 영역 스크롤.
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => InputAction::ScrollHalfPageUp,
            (KeyCode::Char('d'), KeyModifiers::CONTROL) => InputAction::ScrollHalfPageDown,
            (KeyCode::PageUp, _) => InputAction::ScrollPageUp,
            (KeyCode::PageDown, _) => InputAction::ScrollPageDown,
            // buffer-aware 키(편집 / empty-buffer 스크롤·도움말 / cursor 이동).
            (code, modifiers) => self.handle_edit_key(code, modifiers),
        }
    }

    /// buffer 를 만지거나 buffer 상태에 의존하는 키 — Backspace / char / g·G·?
    /// (empty 일 때만 스크롤·도움말) / Up·Down·Left·Right. `handle_key` 분리
    /// (size-limits) + 편집 키 응집.
    fn handle_edit_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> InputAction {
        match (code, modifiers) {
            (KeyCode::Backspace, _) => {
                self.backspace();
                InputAction::Edit
            }
            // FUG-100/147 — g / G / ? 는 입력이 비어 있을 때만 스크롤/도움말.
            (KeyCode::Char('g'), m) if self.is_empty() && m.is_empty() => InputAction::ScrollToTop,
            (KeyCode::Char('G'), m)
                if self.is_empty() && (m.is_empty() || m == KeyModifiers::SHIFT) =>
            {
                InputAction::ScrollToBottom
            }
            (KeyCode::Char('?'), m)
                if self.is_empty() && (m.is_empty() || m == KeyModifiers::SHIFT) =>
            {
                InputAction::Help
            }
            (KeyCode::Char(ch), m) if !m.contains(KeyModifiers::CONTROL) => {
                self.insert_char(ch);
                InputAction::Edit
            }
            (KeyCode::Up, _) => {
                self.move_up();
                InputAction::Edit
            }
            (KeyCode::Down, _) => {
                self.move_down();
                InputAction::Edit
            }
            (KeyCode::Left, _) => {
                self.cursor_left();
                InputAction::Edit
            }
            (KeyCode::Right, _) => {
                self.cursor_right();
                InputAction::Edit
            }
            _ => InputAction::Ignore,
        }
    }

    /// FUG-148 — threshold 초과 paste 를 Paste segment 로 삽입. cursor 의 Text 를
    /// `left`/`right` 로 split → `Text(left) Paste Text(right)`, cursor 를 `right`
    /// offset 0 으로(교대 invariant 보존).
    pub fn insert_paste(&mut self, content: String) {
        let idx = self.cursor.segment_idx;
        let InputSegment::Text(text) = &mut self.segments[idx] else {
            return;
        };
        let right = text.split_off(self.cursor.byte_offset);
        let lines = u32::try_from(content.lines().count()).unwrap_or(u32::MAX);
        let id = self.next_paste_id;
        self.next_paste_id += 1;
        self.segments
            .insert(idx + 1, InputSegment::Paste { id, content, lines });
        self.segments
            .insert(idx + 2, InputSegment::Text(right));
        self.cursor = Cursor {
            segment_idx: idx + 2,
            byte_offset: 0,
        };
        self.history_idx = None;
    }

    /// FUG-148 — threshold 미만 paste(또는 일반 텍스트)를 cursor 의 Text 에 삽입.
    /// `\n` 포함 가능. 빈 문자열은 noop.
    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let idx = self.cursor.segment_idx;
        if let InputSegment::Text(seg) = &mut self.segments[idx] {
            seg.insert_str(self.cursor.byte_offset, text);
            self.cursor.byte_offset += text.len();
            self.history_idx = None;
        }
    }

    fn submit(&mut self) -> InputAction {
        let line = self.flatten();
        self.segments = vec![InputSegment::Text(String::new())];
        self.cursor = Cursor::default();
        self.history_idx = None;
        if !line.trim().is_empty() {
            self.history.append(&line);
        }
        InputAction::Submit(line)
    }

    fn insert_char(&mut self, ch: char) {
        if let InputSegment::Text(s) = &mut self.segments[self.cursor.segment_idx] {
            s.insert(self.cursor.byte_offset, ch);
            self.cursor.byte_offset += ch.len_utf8();
            self.history_idx = None;
        }
    }

    /// Backspace — Text 안 char 삭제. cursor 가 Text offset 0 이고 직전이 Paste 면
    /// *Paste 통째 삭제* + 양옆 Text 병합(FUG-148 D6, 교대 invariant 보존).
    fn backspace(&mut self) {
        if self.cursor.byte_offset > 0 {
            if let InputSegment::Text(s) = &mut self.segments[self.cursor.segment_idx]
                && let Some(ch) = s[..self.cursor.byte_offset].chars().next_back()
            {
                let new_off = self.cursor.byte_offset - ch.len_utf8();
                s.remove(new_off);
                self.cursor.byte_offset = new_off;
                self.history_idx = None;
            }
            return;
        }
        let idx = self.cursor.segment_idx;
        if idx < 2 {
            // 앞에 Paste 없음(맨 앞 Text) — noop.
            return;
        }
        // idx-1 = Paste, idx-2 = Text(left). current Text 를 left 에 병합 후 둘 제거.
        let current = match &self.segments[idx] {
            InputSegment::Text(s) => s.clone(),
            _ => return,
        };
        let left_len = match &self.segments[idx - 2] {
            InputSegment::Text(s) => s.len(),
            _ => return,
        };
        self.segments.remove(idx); // current Text
        self.segments.remove(idx - 1); // Paste
        if let InputSegment::Text(s) = &mut self.segments[idx - 2] {
            s.push_str(&current);
        }
        self.cursor = Cursor {
            segment_idx: idx - 2,
            byte_offset: left_len,
        };
        self.history_idx = None;
    }

    fn cursor_left(&mut self) {
        if self.cursor.byte_offset > 0 {
            if let InputSegment::Text(s) = &self.segments[self.cursor.segment_idx]
                && let Some(ch) = s[..self.cursor.byte_offset].chars().next_back()
            {
                self.cursor.byte_offset -= ch.len_utf8();
            }
            return;
        }
        // offset 0 — 직전 Paste 통째 점프(이전 Text 끝으로).
        if self.cursor.segment_idx >= 2 {
            let prev = self.cursor.segment_idx - 2;
            self.cursor = Cursor {
                segment_idx: prev,
                byte_offset: self.text_len(prev),
            };
        }
    }

    fn cursor_right(&mut self) {
        let len = self.text_len(self.cursor.segment_idx);
        if self.cursor.byte_offset < len {
            if let InputSegment::Text(s) = &self.segments[self.cursor.segment_idx]
                && let Some(ch) = s[self.cursor.byte_offset..].chars().next()
            {
                self.cursor.byte_offset += ch.len_utf8();
            }
            return;
        }
        // Text 끝 — 직후 Paste 통째 점프(다음 Text 시작으로).
        if self.cursor.segment_idx + 2 < self.segments.len() {
            self.cursor = Cursor {
                segment_idx: self.cursor.segment_idx + 2,
                byte_offset: 0,
            };
        }
    }

    /// FUG-148 — Up. single-line 이면 history, multi-line 이면 논리 줄 vertical 이동
    /// (첫 줄에서 Up 이면 history fall-through, D2b).
    fn move_up(&mut self) {
        if self.is_single_line() {
            self.history_prev();
            return;
        }
        let (line, col) = self.line_col_in_segment();
        if line > 0 {
            self.set_col_in_segment(line - 1, col);
        } else if self.cursor.segment_idx == 0 {
            self.history_prev();
        } else {
            // 직전 Paste 위로 — 이전 Text 끝.
            let prev = self.cursor.segment_idx - 2;
            self.cursor = Cursor {
                segment_idx: prev,
                byte_offset: self.text_len(prev),
            };
        }
    }

    /// FUG-148 — Down. single-line 이면 history, multi-line 이면 vertical 이동
    /// (마지막 줄에서 Down 이면 history fall-through, D2b).
    fn move_down(&mut self) {
        if self.is_single_line() {
            self.history_next();
            return;
        }
        let (line, col) = self.line_col_in_segment();
        let last_line = self.last_line_in_segment();
        if line < last_line {
            self.set_col_in_segment(line + 1, col);
        } else if self.cursor.segment_idx + 1 >= self.segments.len() {
            self.history_next();
        } else {
            // 직후 Paste 아래로 — 다음 Text 시작.
            self.cursor = Cursor {
                segment_idx: self.cursor.segment_idx + 2,
                byte_offset: 0,
            };
        }
    }

    /// single-line = Text 단일 segment + `\n` 부재.
    fn is_single_line(&self) -> bool {
        self.segments.len() == 1
            && matches!(&self.segments[0], InputSegment::Text(s) if !s.contains('\n'))
    }

    fn text_len(&self, idx: usize) -> usize {
        match &self.segments[idx] {
            InputSegment::Text(s) => s.len(),
            _ => 0,
        }
    }

    /// cursor 의 Text segment 안 (논리 줄 index, char column).
    fn line_col_in_segment(&self) -> (usize, usize) {
        let InputSegment::Text(s) = &self.segments[self.cursor.segment_idx] else {
            return (0, 0);
        };
        let before = &s[..self.cursor.byte_offset];
        let line = before.matches('\n').count();
        let col = match before.rfind('\n') {
            Some(nl) => before[nl + 1..].chars().count(),
            None => before.chars().count(),
        };
        (line, col)
    }

    fn last_line_in_segment(&self) -> usize {
        match &self.segments[self.cursor.segment_idx] {
            InputSegment::Text(s) => s.matches('\n').count(),
            _ => 0,
        }
    }

    /// cursor 를 같은 Text segment 의 `target_line` 의 `target_col`(char) 자리로.
    /// col 이 줄 길이를 넘으면 줄 끝으로 clamp.
    fn set_col_in_segment(&mut self, target_line: usize, target_col: usize) {
        let InputSegment::Text(s) = &self.segments[self.cursor.segment_idx] else {
            return;
        };
        // target_line 의 시작 byte.
        let mut line = 0usize;
        let mut line_start = 0usize;
        for (i, ch) in s.char_indices() {
            if line == target_line {
                break;
            }
            if ch == '\n' {
                line += 1;
                line_start = i + 1;
            }
        }
        // line_start 부터 target_col char(또는 줄 끝 `\n`/end) 까지 전진.
        let mut offset = line_start;
        for (col, ch) in s[line_start..].chars().enumerate() {
            if ch == '\n' || col == target_col {
                break;
            }
            offset += ch.len_utf8();
        }
        self.cursor.byte_offset = offset;
    }

    /// Ctrl+E — cursor 인접 Paste(직전 우선, 없으면 직후)의 id 로 ExpandPaste.
    /// 인접 Paste 부재 시 Ignore.
    fn expand_adjacent_paste(&self) -> InputAction {
        let idx = self.cursor.segment_idx;
        if self.cursor.byte_offset == 0
            && idx >= 1
            && let InputSegment::Paste { id, .. } = self.segments[idx - 1]
        {
            return InputAction::ExpandPaste { id };
        }
        let at_end = self.cursor.byte_offset == self.text_len(idx);
        if at_end
            && idx + 1 < self.segments.len()
            && let InputSegment::Paste { id, .. } = self.segments[idx + 1]
        {
            return InputAction::ExpandPaste { id };
        }
        InputAction::Ignore
    }

    fn history_prev(&mut self) {
        let new_idx = match self.history_idx {
            None => self.history.len().checked_sub(1),
            Some(0) => Some(0),
            Some(i) => Some(i - 1),
        };
        if let Some(i) = new_idx
            && let Some(line) = self.history.lines().get(i).cloned()
        {
            self.set_from_history(&line);
            self.history_idx = Some(i);
        }
    }

    fn history_next(&mut self) {
        match self.history_idx {
            None => {}
            Some(i) if i + 1 < self.history.len() => {
                self.history_idx = Some(i + 1);
                let line = self.history.lines()[i + 1].clone();
                self.set_from_history(&line);
            }
            Some(_) => {
                // 마지막 history 초과 → live buffer (empty) 로 복귀.
                self.history_idx = None;
                self.segments = vec![InputSegment::Text(String::new())];
                self.cursor = Cursor::default();
            }
        }
    }

    /// history 복원 — flatten 문자열을 단일 Text segment 로(placeholder 구조 소실,
    /// content 는 inline text 로 보존, FUG-148 D5).
    fn set_from_history(&mut self, line: &str) {
        self.segments = vec![InputSegment::Text(line.to_string())];
        self.cursor = Cursor {
            segment_idx: 0,
            byte_offset: line.len(),
        };
    }
}

#[cfg(test)]
mod tests;
