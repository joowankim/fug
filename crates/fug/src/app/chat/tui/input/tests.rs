//! `InputArea` 동작 단위 테스트 — segment/cursor / multi-line / paste / popup /
//! Up·Down / scroll 키 / CJK cursor. FUG-151 에서 size-limits 때문에 `mod.rs`
//! 의 impl 과 분리(동작 변경 0, `super::*` 로 private 접근).

use super::*;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::empty())
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn shift_enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
}

fn type_str(area: &mut InputArea, text: &str) {
    for ch in text.chars() {
        area.handle_key(key(KeyCode::Char(ch)));
    }
}

// ─── segment / cursor 기본 ──────────────────────────────────────────

#[test]
fn new_input_area_is_empty() {
    // arrange + act
    let area = InputArea::new();

    // assert
    assert!(area.is_empty());
    assert_eq!("", area.flatten());
    assert_eq!(Cursor::default(), area.cursor());
    assert!(area.history().is_empty());
}

#[test]
fn char_insert_grows_text_segment_and_cursor() {
    // arrange
    let mut area = InputArea::new();

    // act
    let action = area.handle_key(key(KeyCode::Char('h')));

    // assert
    assert_eq!(InputAction::Edit, action);
    assert_eq!("h", area.flatten());
    assert_eq!(1, area.cursor().byte_offset);
    assert!(!area.is_empty());
}

#[test]
fn backspace_removes_previous_char() {
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "hi");

    // act
    let action = area.handle_key(key(KeyCode::Backspace));

    // assert
    assert_eq!(InputAction::Edit, action);
    assert_eq!("h", area.flatten());
    assert_eq!(1, area.cursor().byte_offset);
}

#[test]
fn backspace_at_empty_buffer_is_noop() {
    // arrange
    let mut area = InputArea::new();

    // act
    area.handle_key(key(KeyCode::Backspace));

    // assert
    assert_eq!("", area.flatten());
}

#[test]
fn left_right_arrows_move_cursor_within_text() {
    let mut area = InputArea::new();
    type_str(&mut area, "hi");
    assert_eq!(2, area.cursor().byte_offset);

    area.handle_key(key(KeyCode::Left));
    assert_eq!(1, area.cursor().byte_offset);

    area.handle_key(key(KeyCode::Right));
    assert_eq!(2, area.cursor().byte_offset);
}

// ─── multi-line / submit / flatten ─────────────────────────────────

#[test]
fn shift_enter_inserts_newline_and_returns_edit() {
    // FUG-148 — Shift+Enter = 줄바꿈(submit 아님).
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "ab");

    // act
    let action = area.handle_key(shift_enter());

    // assert
    assert_eq!(InputAction::Edit, action);
    assert_eq!("ab\n", area.flatten());
}

#[test]
fn enter_returns_submit_with_flattened_line_and_resets() {
    // arrange — multi-line via Shift+Enter.
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    area.handle_key(shift_enter());
    type_str(&mut area, "b");

    // act
    let action = area.handle_key(key(KeyCode::Enter));

    // assert — flatten "a\nb", buffer reset.
    assert_eq!(InputAction::Submit("a\nb".into()), action);
    assert!(area.is_empty());
    assert_eq!(Cursor::default(), area.cursor());
}

#[test]
fn enter_pushes_line_to_history_when_not_blank() {
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "h");
    area.handle_key(key(KeyCode::Enter));
    type_str(&mut area, "i");
    area.handle_key(key(KeyCode::Enter));

    // assert
    assert_eq!(&["h".to_string(), "i".to_string()], area.history());
}

#[test]
fn enter_with_blank_line_does_not_extend_history() {
    let mut area = InputArea::new();
    area.handle_key(key(KeyCode::Enter));
    assert!(area.history().is_empty());
}

// ─── FUG-150: History 통합 (with_history / dedup / snapshot) ──────────────

#[test]
fn with_history_up_restores_last_entry() {
    // arrange — 디스크 로드 상황 모사: 기존 history 로 시작.
    let mut history = History::default();
    history.append("previous prompt");
    let mut area = InputArea::with_history(history);

    // act — ↑ navigate.
    area.handle_key(key(KeyCode::Up));

    // assert — 마지막 history 항목 복원.
    assert_eq!("previous prompt", area.flatten());
}

#[test]
fn submit_consecutive_duplicate_dedups_history() {
    // arrange + act — 같은 입력을 연속 2회 제출.
    let mut area = InputArea::new();
    type_str(&mut area, "same");
    area.handle_key(key(KeyCode::Enter));
    type_str(&mut area, "same");
    area.handle_key(key(KeyCode::Enter));

    // assert — 연속 dedup 으로 1 항목.
    assert_eq!(&["same".to_string()], area.history());
}

#[test]
fn history_snapshot_includes_submitted_line() {
    // arrange + act
    let mut area = InputArea::new();
    type_str(&mut area, "snapshot me");
    area.handle_key(key(KeyCode::Enter));

    // assert — 스냅샷에 새 줄 포함 (디스크 flush 용).
    let snapshot = area.history_snapshot();
    assert_eq!(&["snapshot me".to_string()], snapshot.lines());
}

#[test]
fn cursor_position_multiline_increments_row_per_newline() {
    // FUG-148 QA4 — 여러 `\n` → row 증가.
    let mut area = InputArea::new();
    type_str(&mut area, "ab");
    area.handle_key(shift_enter());
    type_str(&mut area, "cd");
    area.handle_key(shift_enter());
    type_str(&mut area, "e");

    // cursor 끝(3번째 줄, col 1).
    assert_eq!((2, 1), area.cursor_position(20));
}

// ─── paste ──────────────────────────────────────────────────────────

#[test]
fn insert_paste_creates_paste_segment_between_text() {
    // FUG-148 QA10 — paste → Text Paste Text(invariant) + cursor 우측 Text.
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "pre");

    // act — 10 line paste.
    let content = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10".to_string();
    area.insert_paste(content.clone());
    type_str(&mut area, "post");

    // assert — segments = [Text("pre"), Paste{10}, Text("post")].
    assert_eq!(3, area.segments().len());
    match &area.segments()[1] {
        InputSegment::Paste { lines, content: c, id } => {
            assert_eq!(10, *lines);
            assert_eq!(&content, c);
            assert_eq!(0, *id);
        }
        other => panic!("expected Paste, got {other:?}"),
    }
    // flatten = pre + content + post (placeholder 치환).
    assert_eq!(format!("pre{content}post"), area.flatten());
}

#[test]
fn left_right_jump_over_paste_as_atomic_unit() {
    // FUG-148 QA5 — Left/Right 가 Paste 통째 점프.
    // arrange — Text("a") Paste Text("b"), cursor at right Text offset 0.
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    area.insert_paste("x\ny\nz".to_string());
    // cursor 는 right Text(idx 2) offset 0.
    assert_eq!(2, area.cursor().segment_idx);
    assert_eq!(0, area.cursor().byte_offset);

    // act — Left → 직전 Paste 통째 점프 → left Text(idx 0) 끝.
    area.handle_key(key(KeyCode::Left));
    assert_eq!(0, area.cursor().segment_idx);
    assert_eq!(1, area.cursor().byte_offset);

    // act — Right → Paste 통째 점프 → right Text(idx 2) 시작.
    area.handle_key(key(KeyCode::Right));
    assert_eq!(2, area.cursor().segment_idx);
    assert_eq!(0, area.cursor().byte_offset);
}

#[test]
fn backspace_at_paste_boundary_deletes_whole_paste_and_merges_text() {
    // FUG-148 QA12 — cursor 가 Paste 직후 Text offset 0 일 때 Backspace → Paste 제거.
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    area.insert_paste("x\ny\nz".to_string());
    type_str(&mut area, "b");
    // cursor 를 right Text offset 0(= Paste 직후)로 이동: Left 로 b 앞.
    area.handle_key(key(KeyCode::Left)); // cursor at right Text offset 0
    assert_eq!(0, area.cursor().byte_offset);

    // act
    area.handle_key(key(KeyCode::Backspace));

    // assert — Paste 제거 + Text 병합 → "ab".
    assert_eq!(1, area.segments().len());
    assert_eq!("ab", area.flatten());
    assert_eq!(1, area.cursor().byte_offset);
}

#[test]
fn insert_str_adds_text_without_paste_segment() {
    // FUG-148 QA11 — threshold 미만 paste(또는 일반 텍스트)는 Paste segment
    // 없이 cursor 의 Text 에 삽입(`\n` 포함).
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "ab");

    // act — short multi-line 텍스트 삽입.
    area.insert_str("X\nY");

    // assert — segment 1개(Paste 미생성), flatten 정합.
    assert_eq!(1, area.segments().len());
    assert_eq!("abX\nY", area.flatten());
}

#[test]
fn paste_placeholder_format() {
    // FUG-148 QA17 — placeholder 문구.
    assert_eq!(
        "[Pasted 234 lines · Ctrl+E to expand]",
        paste_placeholder(234)
    );
}

// ─── Ctrl+E expand ─────────────────────────────────────────────────

#[test]
fn ctrl_e_adjacent_to_paste_returns_expand_with_id() {
    // FUG-148 QA13 — Ctrl+E(인접 Paste) → ExpandPaste { id }.
    // arrange — cursor at right Text offset 0(Paste 직후).
    let mut area = InputArea::new();
    area.insert_paste("a\nb\nc".to_string());

    // act
    let action = area.handle_key(ctrl('e'));

    // assert
    assert_eq!(InputAction::ExpandPaste { id: 0 }, action);
}

#[test]
fn ctrl_e_without_adjacent_paste_is_ignore() {
    // FUG-148 QA13b — 인접 Paste 부재 → Ignore.
    let mut area = InputArea::new();
    type_str(&mut area, "hello");
    let action = area.handle_key(ctrl('e'));
    assert_eq!(InputAction::Ignore, action);
}

#[test]
fn paste_content_lookup_by_id() {
    let mut area = InputArea::new();
    area.insert_paste("a\nb\nc".to_string());
    assert_eq!(Some("a\nb\nc"), area.paste_content(0));
    assert_eq!(None, area.paste_content(99));
}

// ─── Up/Down: single → history, multi → vertical (D2b) ──────────────

#[test]
fn up_down_navigate_history_when_single_line() {
    // FUG-148 QA8b — single-line 이면 Up/Down = history(현행 보존).
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    area.handle_key(key(KeyCode::Enter));
    type_str(&mut area, "b");
    area.handle_key(key(KeyCode::Enter));

    // act — Up → 최근 "b".
    area.handle_key(key(KeyCode::Up));
    assert_eq!("b", area.flatten());

    // act — Up → "a".
    area.handle_key(key(KeyCode::Up));
    assert_eq!("a", area.flatten());

    // act — Down → "b".
    area.handle_key(key(KeyCode::Down));
    assert_eq!("b", area.flatten());
}

#[test]
fn up_in_multiline_moves_cursor_up_preserving_draft() {
    // FUG-148 QA8c — multi-line 에서 Up → 윗 논리 줄 이동(history 미발동).
    // arrange — "line1\nline2", cursor 끝(line 1).
    let mut area = InputArea::new();
    type_str(&mut area, "line1");
    area.handle_key(shift_enter());
    type_str(&mut area, "line2");
    let (line, _) = area.line_col_in_segment();
    assert_eq!(1, line);

    // act — Up → line 0.
    area.handle_key(key(KeyCode::Up));

    // assert — draft 보존(flatten 불변) + cursor line 0.
    assert_eq!("line1\nline2", area.flatten());
    let (line, col) = area.line_col_in_segment();
    assert_eq!(0, line);
    assert_eq!(5, col); // "line2" 끝 col 5 → line1(len 5) 같은 col.
}

#[test]
fn up_at_first_line_of_multiline_falls_through_to_history() {
    // FUG-148 QA8c — 첫 논리 줄에서 Up → history fall-through.
    // arrange — history 에 "old", 그 후 multi-line draft.
    let mut area = InputArea::new();
    type_str(&mut area, "old");
    area.handle_key(key(KeyCode::Enter));
    type_str(&mut area, "a");
    area.handle_key(shift_enter());
    type_str(&mut area, "b");
    // cursor 를 첫 줄로: Up 한 번(line1→line0).
    area.handle_key(key(KeyCode::Up));
    let (line, _) = area.line_col_in_segment();
    assert_eq!(0, line);

    // act — 첫 줄에서 다시 Up → history "old".
    area.handle_key(key(KeyCode::Up));

    // assert
    assert_eq!("old", area.flatten());
}

// ─── cancel / help / scroll 키 (FUG-100/147 회귀) ────────────────────

#[test]
fn ctrl_c_returns_cancel() {
    let mut area = InputArea::new();
    type_str(&mut area, "h");
    assert_eq!(InputAction::Cancel, area.handle_key(ctrl('c')));
}

#[test]
fn esc_returns_cancel() {
    let mut area = InputArea::new();
    assert_eq!(InputAction::Cancel, area.handle_key(key(KeyCode::Esc)));
}

#[test]
fn unknown_key_returns_ignore() {
    let mut area = InputArea::new();
    let action = area.handle_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::empty()));
    assert_eq!(InputAction::Ignore, action);
}

#[test]
fn non_press_key_event_is_ignored() {
    // FUG-148 — Release/Repeat event 는 Ignore(enhancement 부작용 가드).
    let mut area = InputArea::new();
    let release = KeyEvent {
        code: KeyCode::Char('x'),
        modifiers: KeyModifiers::empty(),
        kind: KeyEventKind::Release,
        state: crossterm::event::KeyEventState::NONE,
    };
    let action = area.handle_key(release);
    assert_eq!(InputAction::Ignore, action);
    assert_eq!("", area.flatten());
}

#[test]
fn page_up_down_return_scroll_actions_without_touching_buffer() {
    let mut area = InputArea::new();
    type_str(&mut area, "h");
    assert_eq!(
        InputAction::ScrollPageUp,
        area.handle_key(key(KeyCode::PageUp))
    );
    assert_eq!(
        InputAction::ScrollPageDown,
        area.handle_key(key(KeyCode::PageDown))
    );
    assert_eq!("h", area.flatten());
}

#[test]
fn ctrl_u_d_return_half_page_scroll() {
    let mut area = InputArea::new();
    assert_eq!(InputAction::ScrollHalfPageUp, area.handle_key(ctrl('u')));
    assert_eq!(InputAction::ScrollHalfPageDown, area.handle_key(ctrl('d')));
}

#[test]
fn g_and_question_on_empty_buffer_return_scroll_and_help() {
    let mut area = InputArea::new();
    assert_eq!(
        InputAction::ScrollToTop,
        area.handle_key(key(KeyCode::Char('g')))
    );
    assert_eq!(
        InputAction::ScrollToBottom,
        area.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT))
    );
    assert_eq!(
        InputAction::Help,
        area.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT))
    );
}

#[test]
fn g_on_non_empty_buffer_inserts_char() {
    let mut area = InputArea::new();
    type_str(&mut area, "h");
    let action = area.handle_key(key(KeyCode::Char('g')));
    assert_eq!(InputAction::Edit, action);
    assert_eq!("hg", area.flatten());
}

// ─── FUG-100 cursor_position (CJK width) 회귀 ───────────────────────

#[test]
fn cursor_position_empty_buffer_is_origin() {
    let area = InputArea::new();
    assert_eq!((0, 0), area.cursor_position(10));
}

#[test]
fn cursor_position_ascii_advances_one_per_char() {
    let mut area = InputArea::new();
    type_str(&mut area, "hello");
    assert_eq!((0, 5), area.cursor_position(10));
}

#[test]
fn cursor_position_cjk_wide_chars_count_as_width_two() {
    let mut area = InputArea::new();
    type_str(&mut area, "안녕");
    // 한글 2 cell * 2 char = col 4.
    assert_eq!((0, 4), area.cursor_position(20));
}

#[test]
fn cursor_position_mixed_ascii_and_cjk() {
    let mut area = InputArea::new();
    type_str(&mut area, "한hi");
    assert_eq!((0, 4), area.cursor_position(20));
}

#[test]
fn cursor_position_wraps_to_next_row_when_col_overflows_width() {
    let mut area = InputArea::new();
    type_str(&mut area, "abcd");
    // area_width=3, abc fit row 0, d wrap row 1 col 1.
    assert_eq!((1, 1), area.cursor_position(3));
}

#[test]
fn cursor_position_wraps_cjk_wide_char_when_it_does_not_fit_remaining_cells() {
    let mut area = InputArea::new();
    type_str(&mut area, "안녕세");
    // area_width=4, 안녕 fit (col 4), 세 wrap (row 1 col 2).
    assert_eq!((1, 2), area.cursor_position(4));
}

#[test]
fn cursor_position_zero_area_width_returns_origin() {
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    assert_eq!((0, 0), area.cursor_position(0));
}

// ─── FUG-149: line-head slash query + replace ───────────────────────

#[test]
fn line_head_slash_query_returns_token_at_line_head() {
    // QA9 — `/sk` (line head) → Some("/sk").
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "/sk");

    // act + assert
    assert_eq!(Some("/sk".to_string()), area.line_head_slash_query());
}

#[test]
fn line_head_slash_query_ignores_mid_line_slash() {
    // QA9/R-mid — `hi /x` 의 `/` 는 line head 아님 → None.
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "hi /x");

    // act + assert
    assert_eq!(None, area.line_head_slash_query());
}

#[test]
fn line_head_slash_query_closes_after_trailing_space() {
    // QA9 — `/quit ` (명령 뒤 공백) → None (이제 args 입력 자리, popup 닫힘).
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "/quit ");

    // act + assert
    assert_eq!(None, area.line_head_slash_query());
}

#[test]
fn line_head_slash_query_empty_buffer_is_none() {
    // QA9 — 빈 버퍼 → None.
    // arrange
    let area = InputArea::new();

    // act + assert
    assert_eq!(None, area.line_head_slash_query());
}

#[test]
fn line_head_slash_query_detects_token_on_second_line() {
    // QA9 — 2번째 줄 line head `/c` → Some("/c").
    // arrange — "a" + 줄바꿈(Shift+Enter) + "/c".
    let mut area = InputArea::new();
    type_str(&mut area, "a");
    area.handle_key(shift_enter());
    type_str(&mut area, "/c");

    // act + assert
    assert_eq!(Some("/c".to_string()), area.line_head_slash_query());
}

#[test]
fn replace_line_head_slash_swaps_token_and_moves_cursor() {
    // QA10 — `/cm` → `/compact`, cursor 토큰 끝.
    // arrange
    let mut area = InputArea::new();
    type_str(&mut area, "/cm");

    // act
    area.replace_line_head_slash("/compact");

    // assert — 버퍼 교체 + cursor 끝.
    assert_eq!("/compact", area.flatten());
    assert_eq!(8, area.cursor().byte_offset);
}
