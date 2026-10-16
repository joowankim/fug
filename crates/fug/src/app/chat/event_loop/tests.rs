use super::*;
use crate::app::chat::skill_policy::SkillPolicyBehavior;

// ─── FUG-148: paste threshold + popup close key ─────────────────────

#[test]
fn should_placeholder_line_threshold_is_inclusive_at_10() {
    // FUG-148 QA9/R3 — 10 lines → true, 9 lines → false (inclusive 경계).
    assert!(should_placeholder(&"x\n".repeat(10)), "10 lines → true");
    assert!(!should_placeholder(&"x\n".repeat(9)), "9 lines → false");
}

#[test]
fn should_placeholder_char_threshold_is_inclusive_at_200() {
    // FUG-148 QA9/R3 — 200 char → true, 199 char → false (단일 줄).
    assert!(should_placeholder(&"a".repeat(200)), "200 char → true");
    assert!(!should_placeholder(&"a".repeat(199)), "199 char → false");
}

#[test]
fn should_placeholder_empty_content_is_false() {
    assert!(!should_placeholder(""));
}

#[test]
fn is_popup_close_key_matches_esc_and_ctrl_e_only() {
    // FUG-148 QA15 — Esc / Ctrl+E 가 popup 닫기 키.
    assert!(is_popup_close_key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::empty()
    )));
    assert!(is_popup_close_key(KeyEvent::new(
        KeyCode::Char('e'),
        KeyModifiers::CONTROL
    )));
    // 일반 키는 닫기 아님.
    assert!(!is_popup_close_key(KeyEvent::new(
        KeyCode::Char('e'),
        KeyModifiers::empty()
    )));
    assert!(!is_popup_close_key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::empty()
    )));
}

#[test]
fn is_popup_close_key_ignores_non_press() {
    // enhancement on 시 Release/Repeat 무시.
    let release = KeyEvent {
        code: KeyCode::Esc,
        modifiers: KeyModifiers::empty(),
        kind: KeyEventKind::Release,
        state: crossterm::event::KeyEventState::NONE,
    };
    assert!(!is_popup_close_key(release));
}

// ─── FUG-152: popup open/close 라우팅 통합 ──────────────────────────
//
// FUG-148 의 popup glue — `InputArea` ↔ `ViewState` 를 잇는 라우팅 — 를
// RunLoop(full AppContext) 구성 없이 추출 free fn (`route_popup_key` /
// `open_paste_expand`) 으로 통합 검증. on_key_event / apply_input_outcome 가
// 동일 fn 을 호출하므로 실 코드 경로를 그대로 거친다.

/// Press kind `KeyEvent` 한 줄 생성 — 테스트 가독성.
fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// `PasteExpand` popup 이 열린 `ViewState` — 닫기 시나리오 arrange 공유.
fn view_with_open_popup() -> ViewState {
    ViewState {
        popup: Some(PopupKind::PasteExpand {
            content: "pasted body".into(),
        }),
        ..Default::default()
    }
}

#[test]
fn ctrl_e_on_adjacent_paste_opens_expand_popup() {
    // FUG-152 QA14 — Ctrl+E(인접 paste) → 실 glue 체인 → PasteExpand popup.
    // arrange — placeholder paste 1개, cursor 가 그 직후(인접).
    let mut input = InputArea::new();
    input.insert_paste("alpha\nbeta\ngamma".to_string());
    let mut view = ViewState::default();

    // act — handle_key → handle_input_action → open_paste_expand (실 경로).
    let InputOutcome::ExpandPaste { id } =
        handle_input_action(input.handle_key(press(KeyCode::Char('e'), KeyModifiers::CONTROL)))
    else {
        panic!("expected ExpandPaste outcome");
    };
    open_paste_expand(&mut view, &input, id);

    // assert — popup 에 paste 원본 전체.
    assert_eq!(
        Some(PopupKind::PasteExpand {
            content: "alpha\nbeta\ngamma".into()
        }),
        view.popup
    );
}

#[test]
fn esc_closes_open_popup_and_consumes_key() {
    // FUG-152 QA15a — popup 열림 + Esc → 닫힘 + 소비(true).
    // arrange
    let mut view = view_with_open_popup();
    let mut input = InputArea::new();

    // act
    let consumed = route_popup_key(&mut view, &mut input, press(KeyCode::Esc, KeyModifiers::empty()));

    // assert
    assert!(consumed, "popup 열림 시 키 소비");
    assert_eq!(None, view.popup);
}

#[test]
fn ctrl_e_closes_open_popup_and_consumes_key() {
    // FUG-152 QA15b — popup 열림 + Ctrl+E → 닫힘 + 소비(true).
    // arrange
    let mut view = view_with_open_popup();
    let mut input = InputArea::new();

    // act
    let consumed = route_popup_key(
        &mut view,
        &mut input,
        press(KeyCode::Char('e'), KeyModifiers::CONTROL),
    );

    // assert
    assert!(consumed);
    assert_eq!(None, view.popup);
}

#[test]
fn other_key_keeps_popup_open_but_still_consumes() {
    // FUG-152 QA15c — popup 열림 + 일반 char → popup 유지(닫기 키 아님) +
    // 소비(true): 하위 input 라우팅 차단 → 입력 버퍼 가림.
    // arrange
    let mut view = view_with_open_popup();
    let mut input = InputArea::new();

    // act
    let consumed = route_popup_key(
        &mut view,
        &mut input,
        press(KeyCode::Char('a'), KeyModifiers::empty()),
    );

    // assert — 키는 소비되되 popup 은 닫히지 않음.
    assert!(consumed, "popup 가 키를 가려 input 라우팅 차단");
    assert!(
        matches!(view.popup, Some(PopupKind::PasteExpand { .. })),
        "닫기 키 아니면 popup 유지"
    );
}

#[test]
fn no_popup_does_not_consume_key() {
    // FUG-152 — popup 부재 → false(=permission/input 라우팅 계속).
    // arrange
    let mut view = ViewState::default();
    let mut input = InputArea::new();

    // act
    let consumed = route_popup_key(
        &mut view,
        &mut input,
        press(KeyCode::Char('a'), KeyModifiers::empty()),
    );

    // assert
    assert!(!consumed);
    assert_eq!(None, view.popup);
}

#[test]
fn open_paste_expand_with_unknown_id_is_noop() {
    // FUG-152 — id 미존재(인접 paste 없음) 시 popup 무변경.
    // arrange — paste 없는 빈 InputArea.
    let input = InputArea::new();
    let mut view = ViewState::default();

    // act
    open_paste_expand(&mut view, &input, 99);

    // assert
    assert_eq!(None, view.popup);
}

#[test]
fn paste_expand_open_then_close_full_cycle() {
    // FUG-152 QA14+QA15 — 열기→닫기 전체 사이클 통합.
    // arrange
    let mut input = InputArea::new();
    input.insert_paste("a\nb\nc".to_string());
    let mut view = ViewState::default();

    // act 1 — Ctrl+E 로 open.
    let InputOutcome::ExpandPaste { id } =
        handle_input_action(input.handle_key(press(KeyCode::Char('e'), KeyModifiers::CONTROL)))
    else {
        panic!("expected ExpandPaste outcome");
    };
    open_paste_expand(&mut view, &input, id);
    assert!(view.popup.is_some(), "open 후 popup 존재");

    // act 2 — Esc 로 close.
    let consumed = route_popup_key(&mut view, &mut input, press(KeyCode::Esc, KeyModifiers::empty()));

    // assert — 사이클 종료 후 popup 없음.
    assert!(consumed);
    assert_eq!(None, view.popup);
}

// ─── FUG-149: slash autocomplete 라우팅·갱신 통합 ───────────────────
//
// `refresh_autocomplete`(open/update/close) + `route_popup_key`→`route_autocomplete_key`
// (nav) 의 실 glue 를 RunLoop 구성 없이 InputArea + ViewState + slash_entries 합성으로
// 검증(FUG-152 식 RunLoop 우회).

/// 각 char 를 InputArea 에 Press 로 타이핑.
fn type_into(input: &mut InputArea, text: &str) {
    for ch in text.chars() {
        input.handle_key(press(KeyCode::Char(ch), KeyModifiers::empty()));
    }
}

/// 열린 SlashAutocomplete popup 의 selected — 아니면 panic.
fn selected_of(view: &ViewState) -> usize {
    match &view.popup {
        Some(PopupKind::SlashAutocomplete { selected, .. }) => *selected,
        other => panic!("expected SlashAutocomplete popup, got {other:?}"),
    }
}

/// 열린 SlashAutocomplete popup 의 trigger 목록 — 아니면 panic.
fn triggers_of(view: &ViewState) -> Vec<String> {
    match &view.popup {
        Some(PopupKind::SlashAutocomplete { entries, .. }) => {
            entries.iter().map(|entry| entry.trigger.clone()).collect()
        }
        other => panic!("expected SlashAutocomplete popup, got {other:?}"),
    }
}

#[test]
fn typing_slash_opens_autocomplete_with_all_entries() {
    // QA11 — `/` 입력 → 전체(표준 5) popup, selected 0.
    // arrange
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();

    // act
    type_into(&mut input, "/");
    refresh_autocomplete(&mut view, &input, &index);

    // assert — 표준 5 (skill 0).
    let expected = vec!["/quit", "/clear", "/compact", "/help", "/save"];
    assert_eq!(expected, triggers_of(&view));
    assert_eq!(0, selected_of(&view));
}

#[test]
fn typing_filters_entries_to_matching_subset() {
    // QA12 — `/cm` → `/compact` 로 좁혀짐(subsequence).
    // arrange
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();

    // act
    type_into(&mut input, "/cm");
    refresh_autocomplete(&mut view, &input, &index);

    // assert
    assert_eq!(vec!["/compact".to_string()], triggers_of(&view));
}

#[test]
fn down_and_up_arrows_cycle_selection() {
    // QA13 — ↓ 가 selected 순환(마지막→처음), ↑ 가 처음→마지막.
    // arrange — 표준 5 entry.
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();
    type_into(&mut input, "/");
    refresh_autocomplete(&mut view, &input, &index);

    // act + assert — ↓×4 → 마지막(4).
    for _ in 0..4 {
        route_popup_key(&mut view, &mut input, press(KeyCode::Down, KeyModifiers::empty()));
    }
    assert_eq!(4, selected_of(&view));

    // 한 번 더 ↓ → 순환 0.
    route_popup_key(&mut view, &mut input, press(KeyCode::Down, KeyModifiers::empty()));
    assert_eq!(0, selected_of(&view));

    // ↑ → 순환 마지막(4).
    route_popup_key(&mut view, &mut input, press(KeyCode::Up, KeyModifiers::empty()));
    assert_eq!(4, selected_of(&view));
}

#[test]
fn tab_selects_trigger_into_buffer_and_closes_popup() {
    // QA14 — Tab → 버퍼 = selected trigger, popup 닫힘.
    // arrange — `/cm` → /compact 단일 매치(selected 0).
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();
    type_into(&mut input, "/cm");
    refresh_autocomplete(&mut view, &input, &index);

    // act
    let consumed = route_popup_key(&mut view, &mut input, press(KeyCode::Tab, KeyModifiers::empty()));

    // assert
    assert!(consumed);
    assert_eq!(None, view.popup);
    assert_eq!("/compact", input.flatten());
}

#[test]
fn esc_closes_autocomplete_and_preserves_buffer() {
    // QA15 — Esc → popup 닫힘, 버퍼 보존.
    // arrange
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();
    type_into(&mut input, "/cm");
    refresh_autocomplete(&mut view, &input, &index);

    // act
    let consumed = route_popup_key(&mut view, &mut input, press(KeyCode::Esc, KeyModifiers::empty()));

    // assert
    assert!(consumed);
    assert_eq!(None, view.popup);
    assert_eq!("/cm", input.flatten());
}

#[test]
fn mid_line_slash_does_not_open_popup() {
    // QA16 — line head 아닌 `/`(예 `ab/`) → popup 안 열림.
    // arrange
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();

    // act
    type_into(&mut input, "ab/");
    refresh_autocomplete(&mut view, &input, &index);

    // assert
    assert_eq!(None, view.popup);
}

#[test]
fn typing_more_chars_while_open_updates_entries() {
    // QA17 — popup 열린 채 char 추가 → entries 갱신(selected 0).
    // arrange — `/c`(prefix /clear·/compact) 후 'o' 추가.
    let mut view = ViewState::default();
    let mut input = InputArea::new();
    let index = SkillIndex::default();
    type_into(&mut input, "/c");
    refresh_autocomplete(&mut view, &input, &index);
    assert_eq!(vec!["/clear", "/compact"], triggers_of(&view));

    // act — 'o' → `/co` → /compact 만.
    type_into(&mut input, "o");
    refresh_autocomplete(&mut view, &input, &index);

    // assert
    assert_eq!(vec!["/compact".to_string()], triggers_of(&view));
    assert_eq!(0, selected_of(&view));
}

// ─── FUG-93: prefill_history 의 화면 표시 자리 invariant ──────────
//
// `--resume <id>` 진입 자리 prompts 가 *2 자리* 흐름 (kernel actor preload +
// TUI view 채움). 본 함수는 *후자* 자리 — view.history 에 prompts 시간 순서대로
// push. resume_prompts 자리 *empty* (디스크 부재) 자리 view 변경 0.

mod prefill_history {
    use fug_types::{AgentMessage, NoCustom, Partial};

    use crate::app::chat::event_loop::prefill_history;
    use crate::app::chat::tui::state::{RenderedMessage, ViewState};

    #[test]
    fn empty_prompts_leaves_view_history_unchanged() {
        // arrange — `--resume <id>` 자리 디스크 부재 / empty session 자리
        // `load_resume_prompts` 가 `Ok(Vec::new())` 반환 → 본 함수 호출 자리
        // 빈 slice. view 의 history 자리 변경 0 명제.
        let mut view = ViewState::default();

        // act
        prefill_history(&mut view, &[]);

        // assert
        assert!(view.history.is_empty());
    }

    #[test]
    fn user_prompts_push_to_history_in_order() {
        // arrange — User 2 자리 commit (디스크 jsonl 의 이전 transcript 자리).
        let prior_user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let latest_user = Partial(AgentMessage::<NoCustom>::User("again".into())).commit();
        let mut view = ViewState::default();

        // act
        prefill_history(&mut view, &[prior_user, latest_user]);

        // assert — history 자리 시간 순서 보존.
        let expected = vec![
            RenderedMessage::User("hi".into()),
            RenderedMessage::User("again".into()),
        ];
        assert_eq!(expected, view.history);
    }
}

// ─── FUG-93: start_auto_resume 의 .resume() 호출 + view 채움 invariant ──

mod start_auto_resume {
    use futures::StreamExt;

    use fug_kernel::EmptyLlm;
    use fug_loop::chat::IdleChat;
    use fug_loop::chat::event::ChatEvent;
    use fug_types::{AgentMessage, AssistantMessage, MessageId, NoCustom, Partial, Stop};

    use crate::app::chat::event_loop::start_auto_resume;
    use crate::app::chat::tui::state::ViewState;

    /// `RunEnded` 자리까지 events drain — 시그널 자리 첫 `Stop` 반환.
    async fn drain_until_run_ended(active: fug_loop::chat::ActiveChat<NoCustom>) -> Stop {
        let mut events = Box::pin(active.events());
        while let Some(ev) = events.next().await {
            if let ChatEvent::RunEnded { stop } = ev {
                return stop;
            }
        }
        panic!("RunEnded not observed");
    }

    #[tokio::test]
    async fn fills_view_then_calls_resume_on_user_last_path() {
        // FUG-93: 정상 *abnormal exit* path — 1차 process 가 user msg 입력
        // 직후 종료 자리. preload transcript.last() = User 자리 .resume() 의
        // setup 자리 PASS path.
        // arrange
        let prior_user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let idle = IdleChat::<NoCustom>::builder()
            .llm(EmptyLlm)
            .preload_transcript(vec![prior_user.clone()])
            .build()
            .await;
        let mut view = ViewState::default();

        // act
        let active = start_auto_resume(&mut view, idle, vec![prior_user]).await;

        // assert — view 1 자리 (User) + .resume() 자리 *.start* 자리 *부재*
        //   명제 (회귀 자리 `.start(prompts)` 자리 자체 자리 jsonl 중복 결함).
        //   `.resume()` 호출 자리 명제 자리는 *Stop::InvalidResume 부재* 자리
        //   간접 자리 — preload(User) 자리 PASS path.
        assert_eq!(1, view.history.len());

        let stop = drain_until_run_ended(active).await;
        assert!(
            !matches!(stop, Stop::InvalidResume),
            "preload(User) 자리 .resume() 자리 PASS path 기대. got: {stop:?}"
        );
    }

    #[tokio::test]
    async fn emits_resume_idle_event_on_assistant_last_path() {
        // FUG-93: 정상 *complete exit* path — 1차 process 가 assistant 응답
        // 자리 종료 자리. preload transcript.last() = Assistant 자리 .resume()
        // 자리 자연 흐름 — FUG-95 후 ResumeIdle 발사 (silent). 사용자가
        // 새 input 입력 시 새 run 자연 진입.
        // arrange
        let prior_user = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let prior_assistant = Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
            id: MessageId("m1".into()),
            content: Vec::new(),
            stop_reason: None,
            usage: None,
        }))
        .commit();
        let idle = IdleChat::<NoCustom>::builder()
            .llm(EmptyLlm)
            .preload_transcript(vec![prior_user.clone(), prior_assistant.clone()])
            .build()
            .await;
        let mut view = ViewState::default();

        // act
        let active =
            start_auto_resume(&mut view, idle, vec![prior_user, prior_assistant]).await;

        // assert — view 2 자리 (User + Assistant) 자리 정상 + .resume() 자리
        //   ResumeIdle 자리 자연 흐름 (FUG-95).
        assert_eq!(2, view.history.len());

        let stop = drain_until_run_ended(active).await;
        assert!(
            matches!(stop, Stop::ResumeIdle),
            "preload(last = Assistant) 자리 .resume() 자리 ResumeIdle 기대. got: {stop:?}"
        );
    }
}

#[tokio::test]
async fn apply_skill_tools_decision_some_activates_subset() {
    // arrange — handle + skill tools Some(["read"]).
    let (behavior, handle) = SkillPolicyBehavior::new();
    let cancel = tokio_util::sync::CancellationToken::new();
    let ctx = fug_kernel::HookCtx::new(&cancel);

    // act — apply_skill_tools_decision.
    apply_skill_tools_decision(&handle, Some(vec!["read".to_string()])).await;

    // assert — bash 호출 시 PolicyViolation (subset 활성 회귀).
    let call = fug_kernel::ToolCallView::new("bash", "{}");
    let decision =
        <SkillPolicyBehavior as fug_loop::chat::ChatBehavior<NoCustom>>::before_tool(
            &behavior, &call, &ctx,
        )
        .await;
    assert_eq!(Some(fug_types::BlockReason::PolicyViolation), decision);
}

#[tokio::test]
async fn apply_skill_tools_decision_none_deactivates() {
    // arrange — handle pre-activated, 그 후 None 진입.
    let (behavior, handle) = SkillPolicyBehavior::new();
    handle
        .activate(std::collections::HashSet::from(["read".to_string()]))
        .await;

    // act — None → deactivate.
    apply_skill_tools_decision(&handle, None).await;

    // assert — bash 호출 통과 (모든 tool 허용 복원).
    let cancel = tokio_util::sync::CancellationToken::new();
    let ctx = fug_kernel::HookCtx::new(&cancel);
    let call = fug_kernel::ToolCallView::new("bash", "{}");
    let decision =
        <SkillPolicyBehavior as fug_loop::chat::ChatBehavior<NoCustom>>::before_tool(
            &behavior, &call, &ctx,
        )
        .await;
    assert_eq!(None, decision);
}
