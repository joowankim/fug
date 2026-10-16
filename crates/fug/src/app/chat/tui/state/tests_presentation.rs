//! `ViewState` 표시 derive 테스트 — status 합성(compose_status / fmt_k /
//! extract_args / summarize_result) + scrollback(FUG-81) + RunEnded→Notice
//! (FUG-86). FUG-151 에서 size-limits 때문에 `mod.rs` 의 impl 과 분리(동작
//! 변경 0, helper 불필요라 `super::*` 만 사용).

use super::*;

// ─── FUG-147: status 합성 (compose_status / fmt_k / extract_args) ────

#[test]
fn initial_status_omits_turn_and_ctx_segments() {
    // FUG-147 — turn / usage 없는 초기 상태.
    let state = ViewState::new("claude-opus-4-7".into(), 200_000);
    assert_eq!("claude-opus-4-7 · idle · ?:help", state.status);
}

#[test]
fn status_includes_ctx_segment_after_usage() {
    // FUG-147 — turn + running + ctx 모두 합성.
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);
    state.apply(&ChatEvent::TurnStart { turn_idx: 3 });
    state.ctx_used = Some(12_000);
    state.refresh_status();
    assert_eq!(
        "claude-opus-4-7 · turn 3 · running · ctx 12k/200k (6%) · ?:help",
        state.status
    );
}

#[test]
fn transient_status_is_recomposed_on_next_state_event() {
    // FUG-147 (D6) — 일시 메시지(help)가 status 덮어쓴 뒤 다음 영구 상태
    // 이벤트가 합성 line 재표시.
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);
    state.status = "/quit  — finish ...".into();

    // act — 다음 TurnStart.
    state.apply(&ChatEvent::TurnStart { turn_idx: 1 });

    // assert — 합성 line 으로 복귀.
    assert_eq!(
        "claude-opus-4-7 · turn 1 · running · ?:help",
        state.status
    );
}

#[test]
fn fmt_k_abbreviates_without_comma() {
    assert_eq!("12k", fmt_k(12_345));
    assert_eq!("200k", fmt_k(200_000));
    assert_eq!("0k", fmt_k(999));
}

#[test]
fn extract_args_preview_picks_primary_field_per_tool() {
    assert_eq!(
        "echo hi",
        extract_args_preview("bash", r#"{"command":"echo hi"}"#)
    );
    assert_eq!(
        "src/main.rs",
        extract_args_preview("read", r#"{"path":"src/main.rs"}"#)
    );
    assert_eq!(
        "src/lib.rs",
        extract_args_preview("edit", r#"{"file_path":"src/lib.rs"}"#)
    );
    // MCP / 미지 tool → 첫 string value.
    assert_eq!(
        "query-value",
        extract_args_preview("mcp_search", r#"{"q":"query-value"}"#)
    );
}

#[test]
fn extract_args_preview_falls_back_on_parse_failure_or_missing_field() {
    // parse 실패 → raw.
    assert_eq!("not json", extract_args_preview("bash", "not json"));
    // 필드 부재 → raw.
    assert_eq!(
        r#"{"other":1}"#,
        extract_args_preview("bash", r#"{"other":1}"#)
    );
    // 빈 object → 빈 preview.
    assert_eq!("", extract_args_preview("bash", "{}"));
    // object 아님 (배열) → raw.
    assert_eq!("[1,2]", extract_args_preview("bash", "[1,2]"));
}

#[test]
fn summarize_result_uses_lines_or_char_count() {
    assert_eq!(Some("3 lines".into()), summarize_result("a\nb\nc"));
    assert_eq!(Some("5 chars".into()), summarize_result("hello"));
    assert_eq!(Some("1.2k".into()), summarize_result(&"x".repeat(1234)));
    assert_eq!(None, summarize_result(""));
    assert_eq!(None, summarize_result("\n\n"));
}

// ─── FUG-81 scrollback ─────────────────────────────────────────────
//
// ScrollState 의 offset_from_bottom semantic — *0 = bottom (stick)*. 양수일수록
// 위쪽 메시지 시야. PageUp/Down/Wheel 핸들러는 *직전 render 가 set 한* 의
// last_viewport_height 를 사용해 step 결정.

#[test]
fn default_scroll_state_is_at_bottom() {
    let state = ViewState::default();
    assert_eq!(0, state.scroll.offset_from_bottom);
    assert_eq!(0, state.scroll.last_viewport_height);
    assert_eq!(0, state.scroll.last_total_lines);
}

#[test]
fn page_up_increases_offset_by_last_viewport_height() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll_page_up();
    assert_eq!(20, state.scroll.offset_from_bottom);
}

#[test]
fn page_up_clamps_at_max_offset_when_near_top() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 70;
    state.scroll_page_up();
    assert_eq!(80, state.scroll.offset_from_bottom);
}

#[test]
fn page_down_decreases_offset_by_last_viewport_height_clamped_at_zero() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 30;
    state.scroll_page_down();
    assert_eq!(10, state.scroll.offset_from_bottom);
    state.scroll_page_down();
    assert_eq!(0, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_line_up_increases_offset_by_n() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll_line_up(3);
    assert_eq!(3, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_line_down_decreases_offset_clamped_at_zero() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 5;
    state.scroll_line_down(3);
    assert_eq!(2, state.scroll.offset_from_bottom);
    state.scroll_line_down(5);
    assert_eq!(0, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_half_page_up_increases_offset_by_half_viewport_height() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll_half_page_up();
    assert_eq!(10, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_half_page_up_clamps_at_max_offset() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 75;
    state.scroll_half_page_up();
    assert_eq!(80, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_half_page_down_decreases_offset_clamped_at_zero() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 12;
    state.scroll_half_page_down();
    assert_eq!(2, state.scroll.offset_from_bottom);
    state.scroll_half_page_down();
    assert_eq!(0, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_to_top_sets_offset_to_max() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll_to_top();
    assert_eq!(80, state.scroll.offset_from_bottom);
}

#[test]
fn scroll_to_bottom_resets_offset_to_zero() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 50;
    state.scroll_to_bottom();
    assert_eq!(0, state.scroll.offset_from_bottom);
}

#[test]
fn new_message_preserves_offset_when_user_scrolled_up() {
    // arrange — 사용자가 30 lines 위로 스크롤. 직후 5 lines 짜리 응답 도착.
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 30;

    // act — 새 frame 의 metrics: total 105.
    state.set_layout_metrics(20, 105);

    // assert — offset 이 5 만큼 증가 → effective_top 보존.
    assert_eq!(35, state.scroll.offset_from_bottom);
}

#[test]
fn new_message_keeps_stick_when_user_at_bottom() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    assert_eq!(0, state.scroll.offset_from_bottom);
    state.set_layout_metrics(20, 105);
    assert_eq!(0, state.scroll.offset_from_bottom);
}

#[test]
fn stick_to_bottom_preserved_when_input_grows_and_message_arrives() {
    // FUG-148 R1/QA20 — input height 가변(viewport 축소)과 새 메시지(total
    // 증가)가 동시에 와도 bottom stick(offset 0) 보존. set_layout_metrics 의
    // delta 로직이 viewport 변동 원인(input height)과 무관하게 invariant 유지.
    // arrange — input min(3) 자리 viewport 19, bottom stick.
    let mut state = ViewState::default();
    state.set_layout_metrics(19, 100);
    assert_eq!(0, state.scroll.offset_from_bottom);

    // act — input 이 커져 viewport 14 로 축소 + 5 line 새 메시지(total 105).
    state.set_layout_metrics(14, 105);

    // assert — 여전히 stick. effective_top = 105 - 14 = 91 (맨 아래 정합).
    assert_eq!(0, state.scroll.offset_from_bottom);
    assert_eq!(91, state.scroll.effective_top());
}

#[test]
fn viewport_shrink_clamps_offset_to_new_max() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 80;
    state.set_layout_metrics(50, 100);
    assert_eq!(50, state.scroll.offset_from_bottom);
}

#[test]
fn effective_top_returns_zero_when_total_less_than_viewport() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 10);
    assert_eq!(0, state.scroll.effective_top());
}

#[test]
fn effective_top_anchors_to_bottom_when_offset_zero() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    assert_eq!(80, state.scroll.effective_top());
}

#[test]
fn effective_top_decreases_with_offset_from_bottom() {
    let mut state = ViewState::default();
    state.set_layout_metrics(20, 100);
    state.scroll.offset_from_bottom = 30;
    assert_eq!(50, state.scroll.effective_top());
}

// ─── FUG-86: ChatEvent::RunEnded → Notice 변환 ──────────────────────

#[test]
fn apply_run_ended_with_stream_error_pushes_error_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::StreamError {
            msg: "gemini 400".into(),
        },
    });
    assert_eq!(
        vec![RenderedMessage::Notice {
            kind: NoticeKind::Error,
            text: "LLM 호출 실패: gemini 400".into(),
        }],
        state.history
    );
}

#[test]
fn apply_run_ended_with_stream_aborted_pushes_error_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::StreamAborted,
    });
    assert_eq!(
        vec![RenderedMessage::Notice {
            kind: NoticeKind::Error,
            text: "LLM 스트림이 중단되었습니다.".into(),
        }],
        state.history
    );
}

#[test]
fn apply_run_ended_with_external_abort_does_not_push_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::ExternalAbort,
    });
    assert!(state.history.is_empty());
}

#[test]
fn apply_run_ended_with_no_tool_calls_does_not_push_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::NoToolCalls,
    });
    assert!(state.history.is_empty());
}

#[test]
fn apply_run_ended_with_all_tools_terminate_does_not_push_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::AllToolsTerminate,
    });
    assert!(state.history.is_empty());
}

#[test]
fn apply_run_ended_with_resume_idle_does_not_push_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::ResumeIdle,
    });
    assert!(state.history.is_empty());
}

#[test]
fn apply_run_ended_with_invalid_resume_pushes_error_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::InvalidResume,
    });
    assert_eq!(
        vec![RenderedMessage::Notice {
            kind: NoticeKind::Error,
            text: "Resume 실패: 마지막 메시지가 부적합합니다.".into(),
        }],
        state.history
    );
}

#[test]
fn apply_run_ended_with_stop_after_turn_pushes_warning_notice() {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::RunEnded {
        stop: Stop::StopAfterTurn,
    });
    assert_eq!(
        vec![RenderedMessage::Notice {
            kind: NoticeKind::Warning,
            text: "turn 한도에 도달했습니다.".into(),
        }],
        state.history
    );
}
