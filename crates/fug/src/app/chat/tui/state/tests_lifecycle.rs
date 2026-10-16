//! `ViewState` lifecycle 테스트 — `apply` 의 agent/turn/message 전이 + message
//! commit + tool 처리(ToolStart·End, FUG-91 한글 매핑 / FUG-96 FIFO / FUG-147
//! ToolResult·resume) + args 추출. FUG-151 에서 size-limits 때문에 `mod.rs` 의
//! impl 과 분리(동작 변경 0). 공유 helper(partial_assistant / committed /
//! nth_toolcall / end_with_outcome*)도 본 파일에 둔다.

use std::sync::Arc;

use fug_types::{
    AgentMessage, AssistantMessage, ContentBlock, MessageId, NoCustom, Partial,
    ReasoningTraceBlock, TextBlock, ToolCallBlock, ToolCallId, ToolResult, Usage,
};

use super::*;

fn partial_assistant(content: Vec<ContentBlock>) -> MessageRef<NoCustom> {
    MessageRef::Partial(Arc::new(Partial(AssistantMessage {
        id: MessageId("m_1".into()),
        content,
        stop_reason: None,
        usage: None,
    })))
}

fn committed<C: fug_types::CustomMsg>(msg: AgentMessage<C>) -> MessageRef<C> {
    MessageRef::Committed(Arc::new(Partial(msg).commit()))
}

/// history 의 `n` 번째 `ToolCall` 의 `(status, summary, args_preview, name)`
/// 추출 — 매칭 아니면 panic. assert dedup.
fn nth_toolcall(state: &ViewState, n: usize) -> (ToolCallStatus, Option<&str>, &str, &str) {
    let toolcall = state
        .history
        .iter()
        .filter(|msg| matches!(msg, RenderedMessage::ToolCall { .. }))
        .nth(n)
        .expect("ToolCall present");
    match toolcall {
        RenderedMessage::ToolCall {
            status,
            summary,
            args_preview,
            name,
            ..
        } => (*status, summary.as_deref(), args_preview.as_str(), name.as_str()),
        other => panic!("expected ToolCall, got {other:?}"),
    }
}

#[test]
fn default_view_state_has_no_popup() {
    // FUG-148 QA16 — popup 기본 None.
    let state = ViewState::default();
    assert_eq!(None, state.popup);
}

#[test]
fn apply_agent_start_sets_activity_running() {
    // arrange
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);

    // act
    state.apply(&ChatEvent::AgentStart);

    // assert — activity running 이 status 에 합성.
    assert_eq!(Activity::Running, state.activity);
    assert!(state.status.contains("running"), "status: {}", state.status);
}

#[test]
fn apply_turn_start_shows_turn_index_and_running() {
    // arrange
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);

    // act
    state.apply(&ChatEvent::TurnStart { turn_idx: 3 });

    // assert
    assert_eq!(Some(3), state.turn);
    assert_eq!(
        "claude-opus-4-7 · turn 3 · running · ?:help",
        state.status
    );
}

#[test]
fn apply_message_start_with_partial_initializes_active_partial() {
    // arrange
    let mut state = ViewState::default();
    let msg = partial_assistant(vec![ContentBlock::Text(TextBlock { text: "hi".into() })]);

    // act
    state.apply(&ChatEvent::MessageStart { message: msg });

    // assert
    assert_eq!(
        Some(RenderedMessage::Assistant {
            text: "hi".into(),
            thinking: None,
        }),
        state.active_partial
    );
}

#[test]
fn apply_assistant_update_replaces_active_partial_with_accumulated_text() {
    // arrange — partial 이 *전체 누적 view* (kernel 의 stream_assistant 가 보장).
    let mut state = ViewState::default();
    let msg = partial_assistant(vec![ContentBlock::Text(TextBlock {
        text: "hello world".into(),
    })]);

    // act
    state.apply(&ChatEvent::AssistantUpdate { message: msg });

    // assert
    assert_eq!(
        Some(RenderedMessage::Assistant {
            text: "hello world".into(),
            thinking: None,
        }),
        state.active_partial
    );
}

#[test]
fn apply_assistant_update_extracts_thinking_when_present() {
    // arrange
    let mut state = ViewState::default();
    let msg = partial_assistant(vec![
        ContentBlock::ReasoningTrace(ReasoningTraceBlock {
            text: "let me consider".into(),
            signature: None,
        }),
        ContentBlock::Text(TextBlock {
            text: "answer".into(),
        }),
    ]);

    // act
    state.apply(&ChatEvent::AssistantUpdate { message: msg });

    // assert
    assert_eq!(
        Some(RenderedMessage::Assistant {
            text: "answer".into(),
            thinking: Some("let me consider".into()),
        }),
        state.active_partial
    );
}

#[test]
fn apply_message_end_for_assistant_flushes_partial_into_history() {
    // arrange
    let mut state = ViewState {
        active_partial: Some(RenderedMessage::Assistant {
            text: "partial".into(),
            thinking: None,
        }),
        ..Default::default()
    };
    let msg = committed::<NoCustom>(AgentMessage::Assistant(AssistantMessage {
        id: MessageId("m_1".into()),
        content: vec![ContentBlock::Text(TextBlock {
            text: "final".into(),
        })],
        stop_reason: None,
        usage: None,
    }));

    // act
    state.apply(&ChatEvent::MessageEnd { message: msg });

    // assert
    assert!(state.active_partial.is_none());
    assert_eq!(
        vec![RenderedMessage::Assistant {
            text: "final".into(),
            thinking: None,
        }],
        state.history
    );
}

#[test]
fn apply_message_end_for_assistant_with_usage_updates_ctx_used() {
    // FUG-147 (D4) — Assistant commit 의 usage.input_tokens = 현재 context
    // 사용량. status 의 ctx segment 에 반영.
    // arrange
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);
    let msg = committed::<NoCustom>(AgentMessage::Assistant(AssistantMessage {
        id: MessageId("m_1".into()),
        content: vec![ContentBlock::Text(TextBlock { text: "ok".into() })],
        stop_reason: None,
        usage: Some(Usage {
            input_tokens: 12_000,
            output_tokens: 80,
        }),
    }));

    // act
    state.apply(&ChatEvent::MessageEnd { message: msg });

    // assert
    assert_eq!(Some(12_000), state.ctx_used);
    assert!(
        state.status.contains("ctx 12k/200k (6%)"),
        "status: {}",
        state.status
    );
}

#[test]
fn apply_message_end_for_user_pushes_user_message() {
    // arrange
    let mut state = ViewState::default();
    let msg = committed::<NoCustom>(AgentMessage::User("hello".into()));

    // act
    state.apply(&ChatEvent::MessageEnd { message: msg });

    // assert
    assert_eq!(vec![RenderedMessage::User("hello".into())], state.history);
}

#[test]
fn apply_tool_start_appends_running_toolcall_to_history() {
    // FUG-147 — ToolStart 는 별 panel 이 아니라 history 안 ToolCall(Running).
    // arrange
    let mut state = ViewState::default();

    // act
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "bash".into(),
        arguments: r#"{"command":"ls -la"}"#.into(),
    });

    // assert — args_preview 는 command 값만 추출.
    assert_eq!(1, state.history.len());
    let (status, summary, args, name) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Running, status);
    assert_eq!(None, summary);
    assert_eq!("ls -la", args);
    assert_eq!("bash", name);
}

#[test]
fn apply_tool_update_leaves_history_unchanged() {
    // arrange
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "echo".into(),
        arguments: "{}".into(),
    });
    let before = state.history.clone();

    // act — η-1 미러 — UI 변경 0.
    state.apply(&ChatEvent::ToolUpdate {
        call_id: ToolCallId("c1".into()),
    });

    // assert
    assert_eq!(before, state.history);
}

#[test]
fn apply_tool_end_with_err_outcome_marks_error() {
    // FUG-91/147 — outcome=Err 자리 status=Error + 한글 summary.
    // arrange
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "echo".into(),
        arguments: "{}".into(),
    });

    // act
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"execution","msg":"boom"}"#.into(),
        },
    });

    // assert
    let (status, summary, _, _) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Error, status);
    assert_eq!(Some("실행 실패: boom"), summary);
}

// ─── FUG-91: ToolEnd { outcome } → ToolCall.summary 매핑 ─────────────

/// FUG-91/147 — 정상 종료 (Q9): outcome=Ok 자리 status=Done + summary=None
/// (size 요약은 ToolResult 자리에서). 노이즈 부재.
#[test]
fn tool_end_with_ok_outcome_marks_done_without_summary() {
    // arrange
    let state = end_with_outcome(ToolOutcome::Ok);

    // assert
    let (status, summary, _, _) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Done, status);
    assert_eq!(None, summary);
}

/// FUG-91 — Q10: ToolError::Execution { msg } 자리 "실행 실패: <msg>".
#[test]
fn tool_end_with_execution_error_displays_korean_summary() {
    let state = end_with_outcome_err(r#"{"error":"execution","msg":"boom"}"#);
    assert_eq!(Some("실행 실패: boom"), nth_toolcall(&state, 0).1);
}

/// FUG-91 — Q11: ToolError::Timeout 자리 "시간 초과" 고정 텍스트.
#[test]
fn tool_end_with_timeout_displays_korean_summary() {
    let state = end_with_outcome_err(r#"{"error":"timeout"}"#);
    assert_eq!(Some("시간 초과"), nth_toolcall(&state, 0).1);
}

/// FUG-91 — Q12: ToolError::Cancelled 자리 summary=None (사용자 의도 노이즈
/// 부재). 단 status=Error 자리 색 분기 보존.
#[test]
fn tool_end_with_cancelled_omits_summary_but_keeps_error() {
    let state = end_with_outcome_err(r#"{"error":"cancelled"}"#);
    let (status, summary, _, _) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Error, status);
    assert_eq!(None, summary);
}

/// FUG-91 — Q13: ToolError::Blocked { reason } 자리 "차단됨: <reason>".
#[test]
fn tool_end_with_blocked_displays_korean_summary() {
    let state = end_with_outcome_err(r#"{"error":"blocked","reason":"user_denied"}"#);
    assert_eq!(Some("차단됨: user_denied"), nth_toolcall(&state, 0).1);
}

/// FUG-91 — Q14: ToolError::InvalidArgs { msg } 자리 "인자 검증 실패: <msg>".
#[test]
fn tool_end_with_invalid_args_displays_korean_summary() {
    let state =
        end_with_outcome_err(r#"{"error":"invalid_args","msg":"path: expected string"}"#);
    assert_eq!(
        Some("인자 검증 실패: path: expected string"),
        nth_toolcall(&state, 0).1
    );
}

/// FUG-91 — Q15: ToolError::NotFound { name } 자리 "등록되지 않은 tool: <name>".
#[test]
fn tool_end_with_not_found_displays_korean_summary() {
    let state = end_with_outcome_err(r#"{"error":"not_found","name":"hallucinated"}"#);
    assert_eq!(
        Some("등록되지 않은 tool: hallucinated"),
        nth_toolcall(&state, 0).1
    );
}

/// FUG-91 — Q16: 도메인 에러 (error 필드 부재) 자리 raw 첫 200자 + … truncate.
#[test]
fn tool_end_with_domain_error_truncates_json_details() {
    let long_msg = "a".repeat(300);
    let raw = format!(r#"{{"stderr":"{long_msg}","exit_code":127}}"#);
    let state = end_with_outcome_err(&raw);
    let summary = nth_toolcall(&state, 0).1.expect("summary set");
    assert!(summary.ends_with('…'), "truncation marker missing: {summary}");
    assert_eq!(201, summary.chars().count(), "200 + ellipsis");
}

/// FUG-91 — Q17: unknown error kind (미래 variant) → truncate fallback.
#[test]
fn tool_end_with_unknown_error_kind_falls_back_to_raw() {
    let raw = r#"{"error":"some_future_variant","data":"...."}"#;
    let state = end_with_outcome_err(raw);
    assert_eq!(Some(raw), nth_toolcall(&state, 0).1);
}

/// FUG-91 — Q18: JSON parse 실패 자리 raw 통과 (truncate fallback).
#[test]
fn tool_end_with_malformed_summary_falls_back_to_raw() {
    let raw = "not a json string";
    let state = end_with_outcome_err(raw);
    assert_eq!(Some(raw), nth_toolcall(&state, 0).1);
}

/// FUG-91 — format_tool_error 직접 단위 (state.apply 우회) — pure 함수 자리
/// 매핑 회귀 봉인.
#[test]
fn format_tool_error_maps_each_known_kind() {
    assert_eq!(
        Some("실행 실패: boom".into()),
        format_tool_error(r#"{"error":"execution","msg":"boom"}"#)
    );
    assert_eq!(
        Some("시간 초과".into()),
        format_tool_error(r#"{"error":"timeout"}"#)
    );
    assert_eq!(None, format_tool_error(r#"{"error":"cancelled"}"#));
    assert_eq!(
        Some("차단됨: user_denied".into()),
        format_tool_error(r#"{"error":"blocked","reason":"user_denied"}"#)
    );
    assert_eq!(
        Some("인자 검증 실패: bad".into()),
        format_tool_error(r#"{"error":"invalid_args","msg":"bad"}"#)
    );
    assert_eq!(
        Some("등록되지 않은 tool: hallu".into()),
        format_tool_error(r#"{"error":"not_found","name":"hallu"}"#)
    );
}

/// 테스트 helper — ToolStart 후 주어진 outcome 으로 ToolEnd 적용한 ViewState.
fn end_with_outcome(outcome: ToolOutcome) -> ViewState {
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "bash".into(),
        arguments: "{}".into(),
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome,
    });
    state
}

/// 테스트 helper — ToolStart 후 outcome=Err { summary: <raw> } ToolEnd 적용.
fn end_with_outcome_err(summary: &str) -> ViewState {
    end_with_outcome(ToolOutcome::Err {
        summary: summary.into(),
    })
}

// ─── FUG-147 (D3): ToolResult → 결과 size 요약 + resume orphan ───────

/// FUG-147 — live Ok 흐름: ToolStart → ToolEnd(Ok) → ToolResult 의 details
/// size 요약이 매칭 ToolCall 에 부착. 별 블록 미생성.
#[test]
fn tool_result_attaches_size_summary_to_matching_toolcall() {
    // arrange — ToolStart + ToolEnd(Ok).
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "bash".into(),
        arguments: r#"{"command":"cargo build"}"#.into(),
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome: ToolOutcome::Ok,
    });

    // act — ToolResult (3 line details).
    let tr = ToolResult::<String> {
        call_id: ToolCallId("c1".into()),
        details: "line1\nline2\nline3".into(),
        is_error: false,
    };
    state.apply(&ChatEvent::MessageEnd {
        message: committed::<NoCustom>(AgentMessage::ToolResult(tr)),
    });

    // assert — ToolCall 1개만, summary 부착, 별 블록 0.
    assert_eq!(1, state.history.len());
    let (status, summary, _, _) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Done, status);
    assert_eq!(Some("3 lines"), summary);
}

/// FUG-147 — live Err 흐름: ToolEnd(Err) 의 한글 summary 가 후속 ToolResult
/// 의 size 요약으로 *덮어써지지 않음*. 중복 블록도 0.
#[test]
fn tool_result_does_not_overwrite_error_summary() {
    // arrange — ToolStart + ToolEnd(Err blocked).
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "bash".into(),
        arguments: r#"{"command":"rm -rf /"}"#.into(),
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"blocked","reason":"policy"}"#.into(),
        },
    });

    // act — ToolResult is_error.
    let tr = ToolResult::<String> {
        call_id: ToolCallId("c1".into()),
        details: "denied".into(),
        is_error: true,
    };
    state.apply(&ChatEvent::MessageEnd {
        message: committed::<NoCustom>(AgentMessage::ToolResult(tr)),
    });

    // assert — 한글 summary 보존, 블록 1개 유지.
    assert_eq!(1, state.history.len());
    let (status, summary, _, _) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Error, status);
    assert_eq!(Some("차단됨: policy"), summary);
}

/// FUG-147 (R5) — resume orphan: ToolStart/ToolEnd 없이 Assistant(ToolCall
/// block) + ToolResult 만 도착(재개) → standalone ToolCall 합성, 이름·args
/// 복원, 결과 미소실.
#[test]
fn resume_tool_result_without_toolcall_synthesizes_from_pending_calls() {
    // arrange — prefill 모사: Assistant(ToolCall block) commit → pending_calls
    // 적재.
    let mut state = ViewState::default();
    let assistant = AssistantMessage {
        id: MessageId("m1".into()),
        content: vec![ContentBlock::ToolCall(ToolCallBlock {
            id: ToolCallId("c1".into()),
            name: "bash".into(),
            arguments: r#"{"command":"ls"}"#.into(),
        })],
        stop_reason: None,
        usage: None,
    };
    state.apply(&ChatEvent::MessageEnd {
        message: committed::<NoCustom>(AgentMessage::Assistant(assistant)),
    });

    // act — ToolResult (ToolStart/ToolEnd 부재).
    let tr = ToolResult::<String> {
        call_id: ToolCallId("c1".into()),
        details: "a\nb\nc".into(),
        is_error: false,
    };
    state.apply(&ChatEvent::MessageEnd {
        message: committed::<NoCustom>(AgentMessage::ToolResult(tr)),
    });

    // assert — Assistant(빈 text) + 합성 ToolCall. 결과 미소실, 이름/args 복원.
    let (status, summary, args, name) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Done, status);
    assert_eq!(Some("3 lines"), summary);
    assert_eq!("ls", args);
    assert_eq!("bash", name);
}

/// FUG-147 (R5) — pending_calls 부재 orphan(이름 복원 불가) → generic "tool".
#[test]
fn resume_tool_result_without_pending_call_uses_generic_name() {
    // arrange — pending_calls 비어 있음.
    let mut state = ViewState::default();

    // act
    let tr = ToolResult::<String> {
        call_id: ToolCallId("c9".into()),
        details: "single line".into(),
        is_error: true,
    };
    state.apply(&ChatEvent::MessageEnd {
        message: committed::<NoCustom>(AgentMessage::ToolResult(tr)),
    });

    // assert — Error + generic 이름, summary 부착.
    let (status, summary, args, name) = nth_toolcall(&state, 0);
    assert_eq!(ToolCallStatus::Error, status);
    assert_eq!("tool", name);
    assert_eq!("", args);
    assert_eq!(Some("11 chars"), summary);
}

// ─── FUG-96: 다중 tool 호출의 ToolEnd 매칭 (ToolCall variant 위) ──────
//
// `finish_tool` 의 매칭 술어가 `call_id 일치 + 진행 중 (Running)` 으로 보강된
// 변경의 회귀 가드. Gemini 합성 id (`fug_call_N`) 의 cross-turn 재사용 시
// 같은 call_id 가 누적 push 되는데, 최초 매칭만 갱신하면 후속 entry 가
// `Running` (대기) 로 남는 결함을 FIFO 매칭으로 차단.

/// FUG-96 — 동일 turn 의 distinct id 다중 호출. push 역순 ToolEnd 도 각
/// entry 가 자신의 call_id 로 정확 매칭.
#[test]
fn apply_tool_end_with_distinct_ids_marks_each_entry_done() {
    // arrange
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("a".into()),
        name: "bash".into(),
        arguments: r#"{"command":"first"}"#.into(),
    });
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("b".into()),
        name: "bash".into(),
        arguments: r#"{"command":"second"}"#.into(),
    });

    // act — push 역순으로 종료.
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("b".into()),
        outcome: ToolOutcome::Ok,
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("a".into()),
        outcome: ToolOutcome::Ok,
    });

    // assert
    assert_eq!(ToolCallStatus::Done, nth_toolcall(&state, 0).0);
    assert_eq!(ToolCallStatus::Done, nth_toolcall(&state, 1).0);
    assert_eq!("first", nth_toolcall(&state, 0).2);
    assert_eq!("second", nth_toolcall(&state, 1).2);
}

/// FUG-96 — 같은 call_id 가 3 entry 로 누적된 상태 (Gemini cross-turn 재사용
/// 모사) 에서 ToolEnd 3회 도착 시 push 순서대로 status 전이. outcome 도 각
/// entry 가 자기 호출 시점 ToolEnd 의 outcome 을 받음.
#[test]
fn apply_tool_end_with_reused_id_marks_each_entry_in_fifo_order() {
    // arrange — 3 ToolStart 같은 id, distinct args.
    let mut state = ViewState::default();
    let id = ToolCallId("fug_call_0".into());
    for arg in ["a", "b", "c"] {
        state.apply(&ChatEvent::ToolStart {
            call_id: id.clone(),
            name: "bash".into(),
            arguments: format!(r#"{{"command":"{arg}"}}"#),
        });
    }

    // act — Ok / Err(blocked, r2) / Ok 순.
    state.apply(&ChatEvent::ToolEnd {
        call_id: id.clone(),
        outcome: ToolOutcome::Ok,
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: id.clone(),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"blocked","reason":"r2"}"#.into(),
        },
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: id.clone(),
        outcome: ToolOutcome::Ok,
    });

    // assert — FIFO 매칭.
    assert_eq!(ToolCallStatus::Done, nth_toolcall(&state, 0).0);
    assert_eq!(ToolCallStatus::Error, nth_toolcall(&state, 1).0);
    assert_eq!(Some("차단됨: r2"), nth_toolcall(&state, 1).1);
    assert_eq!(ToolCallStatus::Done, nth_toolcall(&state, 2).0);
    assert_eq!("a", nth_toolcall(&state, 0).2);
    assert_eq!("b", nth_toolcall(&state, 1).2);
    assert_eq!("c", nth_toolcall(&state, 2).2);
}

/// FUG-96 — 재현 절차 직접 모사. 세 ToolStart(`fug_call_0`) 누적 후 세
/// ToolEnd(blocked) 연속 → 세 entry 모두 차단 표시.
#[test]
fn apply_tool_end_with_reused_id_carries_blocked_outcome_to_each_entry() {
    // arrange
    let mut state = ViewState::default();
    let id = ToolCallId("fug_call_0".into());
    let commands = ["ls -la /", "seq 1 100", "echo long"];
    for cmd in commands {
        state.apply(&ChatEvent::ToolStart {
            call_id: id.clone(),
            name: "bash".into(),
            arguments: format!(r#"{{"command":"{cmd}"}}"#),
        });
    }

    // act — 세 ToolEnd 모두 blocked.
    for _ in 0..3 {
        state.apply(&ChatEvent::ToolEnd {
            call_id: id.clone(),
            outcome: ToolOutcome::Err {
                summary: r#"{"error":"blocked","reason":"policy_violation"}"#.into(),
            },
        });
    }

    // assert — 세 entry 모두 Error + 한글 summary, args FIFO 보존.
    for (i, cmd) in commands.iter().enumerate() {
        let (status, summary, args, _) = nth_toolcall(&state, i);
        assert_eq!(ToolCallStatus::Error, status, "entry[{i}] status");
        assert_eq!(Some("차단됨: policy_violation"), summary, "entry[{i}] summary");
        assert_eq!(*cmd, args, "entry[{i}] args");
    }
}

/// FUG-96 — 매칭 entry 가 부재할 때 (모두 Done) 추가 ToolEnd 는 silent noop.
#[test]
fn apply_tool_end_without_matching_running_entry_is_silent_noop() {
    // arrange — 1 entry, 이미 Done.
    let mut state = ViewState::default();
    state.apply(&ChatEvent::ToolStart {
        call_id: ToolCallId("c1".into()),
        name: "echo".into(),
        arguments: "{}".into(),
    });
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome: ToolOutcome::Ok,
    });
    let before = state.history.clone();

    // act — 매칭되는 Running entry 부재 자리 추가 ToolEnd.
    state.apply(&ChatEvent::ToolEnd {
        call_id: ToolCallId("c1".into()),
        outcome: ToolOutcome::Err {
            summary: r#"{"error":"execution","msg":"boom"}"#.into(),
        },
    });

    // assert — history 무변.
    assert_eq!(before, state.history);
}

#[test]
fn apply_turn_end_keeps_turn_index() {
    // arrange
    let mut state = ViewState::new("claude-opus-4-7".into(), 200_000);

    // act
    state.apply(&ChatEvent::TurnEnd { turn_idx: 2 });

    // assert
    assert_eq!(Some(2), state.turn);
    assert!(state.status.contains("turn 2"), "status: {}", state.status);
}

#[test]
fn apply_agent_end_sets_idle_and_clears_active_partial() {
    // arrange
    let mut state = ViewState {
        active_partial: Some(RenderedMessage::Assistant {
            text: "leftover".into(),
            thinking: None,
        }),
        model: "claude-opus-4-7".into(),
        ctx_max: 200_000,
        activity: Activity::Running,
        ..Default::default()
    };

    // act
    state.apply(&ChatEvent::AgentEnd);

    // assert
    assert_eq!(Activity::Idle, state.activity);
    assert!(state.active_partial.is_none());
    assert!(state.status.contains("idle"), "status: {}", state.status);
}
