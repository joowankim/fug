//! `ViewState` — render-only state + `ChatEvent` → mutation 순수 함수.
//!
//! kernel / chat-loop 의 상태 (transcript / actor) 와 **별** 자리 — UI 가
//! 표시할 *시각화 view*. ChatEvent 가 *single source of truth*, ViewState 는
//! *읽기 위주 derived*.
//!
//! FUG-147 — tool 은 별 panel 이 아니라 history 안 `RenderedMessage::ToolCall`
//! 로 *인라인* 표시. status line 은 `model / turn / activity / ctx / hint` 를
//! 구조화 필드에서 합성 (`compose_status`).

use std::collections::HashMap;

use fug_loop::chat::ChatEvent;
use fug_types::{
    AgentMessage, AssistantMessage, Committed, ContentBlock, MessageRef, NoCustom, Stop,
    ToolCallId, ToolOutcome, ToolResult,
};
use serde_json::Value;

use crate::app::chat::slash_entries::SlashEntry;

/// fug 의 UI 렌더 상태 — 모든 ChatEvent 변환의 *결과 누적*.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ViewState {
    /// 커밋된 메시지 sequence — User / Assistant / ToolCall / Notice 순서.
    pub history: Vec<RenderedMessage>,
    /// 현재 streaming 중 assistant partial. `MessageEnd` 도달 시 history 로
    /// flush + None reset.
    pub active_partial: Option<RenderedMessage>,
    /// `before_tool` slot 의 사용자 결정 대기 — 본 필드 채워있는 동안 UI 가
    /// modal prompt 표시. App layer 가 `permission::PermissionState` 와 동기화.
    pub pending_permission: Option<PendingPermission>,
    /// status line 의 *렌더 캐시*. 영구 상태 이벤트는 `compose_status` 로
    /// 재합성, 일시 메시지(help / error / ack)는 app layer 가 직접 덮어씀.
    pub status: String,
    /// FUG-81 — 대화 영역 스크롤백 상태. 직전 render frame 이 layout metrics 를
    /// `set_layout_metrics` 로 set, key/mouse handler 가 read-only 사용.
    pub scroll: ScrollState,
    /// FUG-147 — status 합성 입력: 현재 모델 이름. `ViewState::new` 에서 주입.
    pub model: String,
    /// FUG-147 — status 합성 입력: 마지막 turn idx. `None` = turn 시작 전.
    pub turn: Option<u32>,
    /// FUG-147 — status 합성 입력: agent 활동 상태 (idle / running).
    pub activity: Activity,
    /// FUG-147 — status 합성 입력: 현재 context 사용량 (마지막 turn 의
    /// `input_tokens`, FUG-66). `None` = LLM 응답 전.
    pub ctx_used: Option<u32>,
    /// FUG-147 — status 합성 입력: context budget 최댓값 (model→window 매핑,
    /// `ViewState::new` 에서 주입). 0 이면 ctx segment 의 `%` 미표시.
    pub ctx_max: u32,
    /// FUG-147 — resume orphan(R5) 의 이름·args 복원용. Assistant commit 자리
    /// `ContentBlock::ToolCall` 블록을 적재 → ToolResult 가 매칭 ToolCall 부재
    /// 시 (재개) call_id 로 조회. live flow 에서는 매칭 ToolCall 이 먼저 잡혀
    /// 미사용.
    pub pending_calls: HashMap<ToolCallId, (String, String)>,
    /// FUG-148 — 중앙 모달 popup overlay. `Some` 인 동안 render 가 history 위에
    /// 모달 표시 + event_loop 가 key 를 popup 우선 라우팅(Esc/Ctrl+E 닫기).
    pub popup: Option<PopupKind>,
}

/// FUG-148 — popup overlay 종류. PR2 의 autocomplete variant 가 후속 합류.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PopupKind {
    /// paste placeholder 의 `Ctrl+E` expand — 읽기 전용 content 모달.
    PasteExpand {
        /// 표시할 paste 원본 전체.
        content: String,
    },
    /// FUG-149 — `/`(line head) slash autocomplete. 반(半)모달 — ↑↓/Tab/Enter/Esc
    /// 만 가로채고 char/Backspace 는 편집 통과 + 매 edit 마다 갱신(event_loop).
    SlashAutocomplete {
        /// 현재 query 로 필터된 후보(표준 먼저 + skill). 빈 vec 면 popup 미표시.
        entries: Vec<SlashEntry>,
        /// 하이라이트 index — `entries` 범위 안. ↑↓ 가 순환 이동.
        selected: usize,
        /// 현재 line-head slash 토큰(`/cm` 류). 갱신 기준 + 표시용.
        query: String,
    },
}

/// 대화 영역 스크롤백 상태 (FUG-81).
///
/// `offset_from_bottom = 0` 이 *맨 아래* (stick-to-bottom). 양수일수록 위쪽
/// 메시지 시야. PageUp/PageDown 은 `last_viewport_height` 만큼, mouse wheel 은
/// tick 당 3 lines (`MOUSE_WHEEL_LINES`) 만큼 이동.
///
/// new 메시지 도착 자리 (`set_layout_metrics` 호출 자리에 `last_total_lines`
/// 변화로 감지) `offset > 0` 이면 *delta 만큼 offset 증가* — 사용자가 보던
/// `effective_top` 보존. offset 0 자리 (stick) 그대로 0.
///
/// `last_viewport_height` / `last_total_lines` 는 render 가 *매 frame set*,
/// handler 가 read-only. ratatui Paragraph 의 wrap 자리는 *논리 line offset*
/// 으로 충분 — wrap-aware 정확도는 정확 minimal 대비 비용 ↑↑.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct ScrollState {
    /// 하단으로부터 위로 스크롤한 *line offset*. 0 = bottom (stick).
    pub offset_from_bottom: u16,
    /// 직전 render frame 의 history viewport height (line 수).
    pub last_viewport_height: u16,
    /// 직전 render frame 의 history paragraph 총 line 수.
    pub last_total_lines: u16,
}

impl ScrollState {
    /// 현재 paragraph 의 *top line offset* — `Paragraph::scroll((y, x))` 의 y.
    ///
    /// `total - viewport - offset_from_bottom` — saturating_sub 으로 underflow
    /// 차단 (total < viewport 자리 0).
    pub fn effective_top(&self) -> u16 {
        self.last_total_lines
            .saturating_sub(self.last_viewport_height)
            .saturating_sub(self.offset_from_bottom)
    }

    /// `total - viewport` — offset 의 *최대값* (그 이상은 paragraph 의 top 을
    /// 넘어감). clamp 자리.
    fn max_offset(&self) -> u16 {
        self.last_total_lines
            .saturating_sub(self.last_viewport_height)
    }
}

/// mouse wheel tick 당 line 수. iTerm2 / VSCode / Claude Code default 정합.
pub const MOUSE_WHEEL_LINES: u16 = 3;

/// 렌더된 메시지 — history / active_partial 의 element.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderedMessage {
    /// 사용자 입력.
    User(String),
    /// Assistant 응답 — text 본문 + 옵션 thinking.
    Assistant {
        /// `ContentBlock::Text` 들의 concat.
        text: String,
        /// `ContentBlock::ReasoningTrace` 들의 concat — 있으면 별 영역 (또는 collapsed)
        /// 표시.
        thinking: Option<String>,
    },
    /// Tool 호출 — Assistant turn 의 *인라인 자식* (FUG-147).
    ///
    /// `ToolStart` 가 `Running` 으로 push, `ToolEnd` 가 `Done`/`Error` 로 전이,
    /// `MessageEnd(ToolResult)` 가 `summary` (결과 size 요약) 채움. 재개(R5)
    /// 자리는 `ToolStart`/`ToolEnd` 부재라 ToolResult 가 직접 합성 push.
    ToolCall {
        /// kernel 의 tool call 식별자.
        call_id: ToolCallId,
        /// 호출 대상 tool 이름.
        name: String,
        /// tool 별 *주요 필드* 값만 추출 (bash→command, read/write/edit→path,
        /// 그 외→첫 string value). `extract_args_preview` 산출.
        args_preview: String,
        /// 진행 상태 — UI 가 `…`/`✓`/`✗` 분기.
        status: ToolCallStatus,
        /// 결과/에러 1-line 요약. `Done` 자리 size 요약(`"N lines"`/`"1.2k"`),
        /// `Error` 자리 FUG-91 한글 매핑. `None` = 요약 미도달.
        summary: Option<String>,
    },
    /// 비정상 종료 / 운영 한도 알림 (FUG-86, FUG-90).
    /// `Stop::StreamError` / `StreamAborted` / `InvalidResume` 자리 Error (빨강),
    /// `StopAfterTurn` 자리 Warning (노랑). 정상 종료 (`NoToolCalls` /
    /// `AllToolsTerminate`) 와 사용자 cancel (`ExternalAbort`) 그리고
    /// *대화 자연 종료 후 재개* (`ResumeIdle`, FUG-95) 자리는 본 variant
    /// push 부재.
    Notice {
        /// 색 / prefix 분류.
        kind: NoticeKind,
        /// 사용자 노출 텍스트.
        text: String,
    },
}

/// `RenderedMessage::ToolCall` 의 진행 상태 (FUG-147).
///
/// `#[non_exhaustive]` — 후속 variant (`Cancelled` 자리 등) 추가가 외부 crate
/// 비파괴 — 부모 `RenderedMessage` 정합.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolCallStatus {
    /// `ToolStart` 후 `ToolEnd` 전 — `…` (정적, spinner 는 별 PR).
    Running,
    /// `ToolEnd { Ok }` 또는 재개의 정상 ToolResult — `✓`.
    Done,
    /// `ToolEnd { Err }` 또는 재개의 `is_error` ToolResult — `✗`.
    Error,
}

/// status line 의 agent 활동 상태 (FUG-147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Activity {
    /// run 진행 중 아님 — `AgentEnd` 후 / 초기.
    #[default]
    Idle,
    /// `AgentStart` ~ `AgentEnd` 사이.
    Running,
}

/// `RenderedMessage::Notice` 의 시각 분류.
///
/// `#[non_exhaustive]` — 후속 variant (`Info` / `Success` 자리 등) 추가가
/// 외부 crate 비파괴 — 부모 `RenderedMessage` (`#[non_exhaustive]`) 정합.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NoticeKind {
    /// 비정상 종료 — 빨강 색 + `"⚠ "` prefix.
    Error,
    /// 운영 한도 / 경고 — 노랑 색 + `"⚠ "` prefix.
    Warning,
}

/// UI 가 표시할 permission prompt 의 *읽기 view*. `permission::PendingRequest`
/// 의 *decision 필드 제외 view* — UI 는 결정 슬롯에 의존 안 함 (별 channel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermission {
    /// 호출 대상 tool 이름.
    pub tool_name: String,
    /// args raw JSON preview.
    pub args_preview: String,
}

impl ViewState {
    /// 모델 이름 + context budget 최댓값으로 초기화 — status line 초기 합성 포함.
    ///
    /// `model` 은 status 의 첫 segment, `ctx_max` 는 ctx segment 의 분모. 둘 다
    /// app layer (`RunLoop::new`) 가 주입.
    pub fn new(model: String, ctx_max: u32) -> Self {
        let mut state = Self {
            model,
            ctx_max,
            ..Default::default()
        };
        state.refresh_status();
        state
    }

    /// `ChatEvent` 1개 적용 — *순수 mutation* (외부 부수효과 0). UI 의 render
    /// 사이클은 *별 함수* (`tui::render`).
    pub fn apply(&mut self, event: &ChatEvent<NoCustom>) {
        match event {
            ChatEvent::AgentStart => {
                self.activity = Activity::Running;
                self.refresh_status();
            }
            ChatEvent::TurnStart { turn_idx } => {
                self.turn = Some(*turn_idx);
                self.activity = Activity::Running;
                self.refresh_status();
            }
            ChatEvent::MessageStart {
                message: MessageRef::Partial(arc),
            }
            | ChatEvent::AssistantUpdate {
                message: MessageRef::Partial(arc),
            } => self.start_streaming(&arc.0),
            // FUG-80 — live flow + `--resume` 양쪽 진입 (commit_message doc 참조).
            ChatEvent::MessageEnd {
                message: MessageRef::Committed(arc),
            } => self.commit_message(arc.as_ref()),
            ChatEvent::ToolStart {
                call_id,
                name,
                arguments,
            } => self.start_tool(call_id.clone(), name.clone(), arguments),
            ChatEvent::ToolEnd { call_id, outcome } => self.finish_tool(call_id, outcome),
            ChatEvent::TurnEnd { turn_idx } => {
                self.turn = Some(*turn_idx);
                self.refresh_status();
            }
            ChatEvent::AgentEnd => {
                self.activity = Activity::Idle;
                self.active_partial = None;
                self.refresh_status();
            }
            ChatEvent::RunEnded { stop } => {
                if let Some((kind, text)) = stop_to_notice(stop) {
                    self.history.push(RenderedMessage::Notice { kind, text });
                }
            }
            // ChatEvent::ToolUpdate (η-1 미러, UI 변경 0) + 후속 variant
            // (`#[non_exhaustive]`) — silent skip.
            _ => {}
        }
    }

    /// 구조화 필드 → status 캐시 재합성 (영구 상태 이벤트 자리).
    fn refresh_status(&mut self) {
        self.status = self.compose_status();
    }

    /// status line 합성 — `model · turn N · idle/running · ctx Uk/Mk (P%) · ?:help`.
    ///
    /// 값 없는 segment 는 생략 (model 빈 / turn None / ctx_used None). ctx 의
    /// `%` 는 `ctx_max > 0` 자리만 (0 이면 `ctx Uk` 만).
    fn compose_status(&self) -> String {
        let mut segs: Vec<String> = Vec::new();
        if !self.model.is_empty() {
            segs.push(self.model.clone());
        }
        if let Some(turn) = self.turn {
            segs.push(format!("turn {turn}"));
        }
        segs.push(
            match self.activity {
                Activity::Running => "running",
                Activity::Idle => "idle",
            }
            .to_string(),
        );
        if let Some(used) = self.ctx_used {
            if self.ctx_max > 0 {
                let pct = (u64::from(used) * 100 / u64::from(self.ctx_max)) as u32;
                segs.push(format!("ctx {}/{} ({pct}%)", fmt_k(used), fmt_k(self.ctx_max)));
            } else {
                segs.push(format!("ctx {}", fmt_k(used)));
            }
        }
        segs.push("?:help".to_string());
        segs.join(" · ")
    }

    fn start_streaming(&mut self, partial: &AssistantMessage) {
        let (text, thinking) = extract_assistant_view(&partial.content);
        self.active_partial = Some(RenderedMessage::Assistant { text, thinking });
    }

    /// `MessageEnd { Committed }` — history 에 메시지 push + active_partial reset.
    ///
    /// FUG-80 — *live flow* 자리도 진입. chat routing 의 commits arm 이 매 commit
    /// 자리 derive (`docs/concept/03-channels.md:76` *MessageEnd 이벤트 유래*).
    /// `--resume` 의 `prefill_history` 도 본 경로 공유 — 두 경로 모두 history 에
    /// push 하고 active_partial 을 reset 한다. 본 처리 부재 시 chat-cli 가 history
    /// 에 메시지를 누적 못 함 (Gemini streaming 자리 partial 깜빡임 root cause).
    fn commit_message(&mut self, committed: &Committed<AgentMessage<NoCustom>>) {
        self.active_partial = None;
        match committed.get() {
            AgentMessage::User(text) => self.history.push(RenderedMessage::User(text.clone())),
            AgentMessage::Assistant(am) => self.commit_assistant(am),
            AgentMessage::ToolResult(tr) => self.commit_tool_result(tr),
            // Custom 은 driver-specific — chat-cli 표시 0.
            AgentMessage::Custom(_) => {}
        }
    }

    fn commit_assistant(&mut self, am: &AssistantMessage) {
        let (text, thinking) = extract_assistant_view(&am.content);
        // FUG-147 (R5) — ToolCall content block 을 pending_calls 적재. 재개 자리
        // ToolResult 가 매칭 ToolCall 부재 시 이름·args 복원에 사용. live flow
        // 에서는 ToolStart 가 ToolCall 을 먼저 push 해 orphan 분기 미진입(무해).
        for block in &am.content {
            if let ContentBlock::ToolCall(tc) = block {
                let preview = extract_args_preview(&tc.name, &tc.arguments);
                self.pending_calls
                    .insert(tc.id.clone(), (tc.name.clone(), preview));
            }
        }
        // FUG-66/147 — 마지막 turn 의 input_tokens = 현재 context 사용량. usage
        // 동반 commit 자리만 갱신 후 status 재합성.
        if let Some(usage) = am.usage {
            self.ctx_used = Some(usage.input_tokens);
            self.refresh_status();
        }
        self.history
            .push(RenderedMessage::Assistant { text, thinking });
    }

    /// `MessageEnd(ToolResult)` — 결과 size 요약을 매칭 ToolCall 에 부착하거나
    /// (live), 매칭 부재 시 재개(R5) orphan 으로 합성 push.
    fn commit_tool_result(&mut self, tr: &ToolResult<String>) {
        let summary = summarize_result(&tr.details);
        // 1) call_id 매칭 + summary 미설정 ToolCall (live Ok-Done) 에 size 요약
        //    부착. FUG-96 FIFO — 같은 id 누적 자리 *최초* 미설정 entry.
        let attach_idx = self.history.iter().position(|msg| {
            matches!(
                msg,
                RenderedMessage::ToolCall { call_id: cid, summary: None, .. }
                if cid == &tr.call_id
            )
        });
        if let Some(i) = attach_idx {
            if let RenderedMessage::ToolCall { status, summary: slot, .. } = &mut self.history[i] {
                *slot = summary;
                if tr.is_error {
                    *status = ToolCallStatus::Error;
                }
            }
            return;
        }
        // 2) 이미 summary 설정된 매칭 ToolCall (live Err 한글) 존재 → noop.
        //    한글 매핑 보존 + 중복 합성 차단.
        let has_match = self.history.iter().any(|msg| {
            matches!(msg, RenderedMessage::ToolCall { call_id: cid, .. } if cid == &tr.call_id)
        });
        if has_match {
            return;
        }
        // 3) resume orphan (R5) — 매칭 ToolCall 부재. pending_calls 로 이름·args
        //    복원(없으면 generic) 후 합성 push.
        let (name, args_preview) = self
            .pending_calls
            .get(&tr.call_id)
            .cloned()
            .unwrap_or_else(|| ("tool".to_string(), String::new()));
        self.history.push(RenderedMessage::ToolCall {
            call_id: tr.call_id.clone(),
            name,
            args_preview,
            status: if tr.is_error {
                ToolCallStatus::Error
            } else {
                ToolCallStatus::Done
            },
            summary,
        });
    }

    fn start_tool(&mut self, call_id: ToolCallId, name: String, arguments: &str) {
        let args_preview = extract_args_preview(&name, arguments);
        self.history.push(RenderedMessage::ToolCall {
            call_id,
            name,
            args_preview,
            status: ToolCallStatus::Running,
            summary: None,
        });
    }

    fn finish_tool(&mut self, call_id: &ToolCallId, outcome: &ToolOutcome) {
        // FUG-96 — *진행 중* (`Running`) entry 중 최초 매칭만 갱신. id 단독
        // 매칭은 Gemini 합성 id (`fug_call_N`) 의 cross-turn 재사용 시나리오에서
        // 후속 ToolEnd 가 같은 첫 entry 만 다시 갱신 → 후속 entry 가 `…` (대기)
        // 로 남는 결함 (`apply_tool_end_with_reused_id_*` 회귀 가드). FIFO 매칭의
        // 근거 — cross-turn 재사용은 turn 의 sequential 진행으로 ToolStart push
        // 순서 ≡ ToolEnd 도착 순서 자연 성립; 동일 turn 내 parallel batch 는
        // Gemini 가 distinct id (per-stream counter) 발화라 본 FIFO 가정과 무관.
        let idx = self.history.iter().position(|msg| {
            matches!(
                msg,
                RenderedMessage::ToolCall { call_id: cid, status: ToolCallStatus::Running, .. }
                if cid == call_id
            )
        });
        let Some(i) = idx else { return };
        let RenderedMessage::ToolCall { status, summary, .. } = &mut self.history[i] else {
            return;
        };
        if outcome.is_err() {
            *status = ToolCallStatus::Error;
            *summary = match outcome {
                ToolOutcome::Err { summary: s } => format_tool_error(s),
                // `ToolOutcome` 의 `#[non_exhaustive]` 자리 wildcard. 새 variant
                // 도입 시 본 함수 case 추가 — silent None 자리 정보 손실 trigger.
                _ => None,
            };
        } else {
            // Ok — size 요약은 ToolResult 자리에서 부착 (summary None 유지).
            *status = ToolCallStatus::Done;
        }
    }

    /// FUG-81 — render frame 의 history paragraph 측정값을 *상태에 기록*.
    ///
    /// 두 책임:
    /// 1. `last_viewport_height` / `last_total_lines` 갱신 — handler 의 step 계산
    ///    + render 의 effective_top 계산 자리 입력.
    /// 2. *새 메시지 도착 자리 사용자 시야 보존* — `offset > 0` (스크롤 중) 이고
    ///    total 이 증가했으면 delta 만큼 offset 도 증가. offset 0 (stick) 자리는
    ///    그대로 0 유지 → bottom anchor.
    /// 3. clamp — viewport 축소 / total 축소 자리 max_offset 으로 offset 압축.
    pub fn set_layout_metrics(&mut self, viewport_height: u16, total_lines: u16) {
        let total_delta = total_lines.saturating_sub(self.scroll.last_total_lines);
        if self.scroll.offset_from_bottom > 0 && total_delta > 0 {
            self.scroll.offset_from_bottom =
                self.scroll.offset_from_bottom.saturating_add(total_delta);
        }
        self.scroll.last_viewport_height = viewport_height;
        self.scroll.last_total_lines = total_lines;
        let max = self.scroll.max_offset();
        if self.scroll.offset_from_bottom > max {
            self.scroll.offset_from_bottom = max;
        }
    }

    /// PageUp — `last_viewport_height` 만큼 위로 (offset 증가).
    pub fn scroll_page_up(&mut self) {
        let step = self.scroll.last_viewport_height;
        self.scroll.offset_from_bottom = self
            .scroll
            .offset_from_bottom
            .saturating_add(step)
            .min(self.scroll.max_offset());
    }

    /// PageDown — `last_viewport_height` 만큼 아래로 (offset 감소, 0 clamp).
    pub fn scroll_page_down(&mut self) {
        let step = self.scroll.last_viewport_height;
        self.scroll.offset_from_bottom = self.scroll.offset_from_bottom.saturating_sub(step);
    }

    /// Mouse wheel up — `n` lines 위로 (offset 증가).
    pub fn scroll_line_up(&mut self, n: u16) {
        self.scroll.offset_from_bottom = self
            .scroll
            .offset_from_bottom
            .saturating_add(n)
            .min(self.scroll.max_offset());
    }

    /// Mouse wheel down — `n` lines 아래로 (offset 감소, 0 clamp).
    pub fn scroll_line_down(&mut self, n: u16) {
        self.scroll.offset_from_bottom = self.scroll.offset_from_bottom.saturating_sub(n);
    }

    /// FUG-100 — Ctrl+u (vim half-page up). `last_viewport_height / 2` 만큼 offset 증가.
    pub fn scroll_half_page_up(&mut self) {
        let step = self.scroll.last_viewport_height / 2;
        self.scroll.offset_from_bottom = self
            .scroll
            .offset_from_bottom
            .saturating_add(step)
            .min(self.scroll.max_offset());
    }

    /// FUG-100 — Ctrl+d (vim half-page down). `last_viewport_height / 2` 만큼 offset 감소.
    pub fn scroll_half_page_down(&mut self) {
        let step = self.scroll.last_viewport_height / 2;
        self.scroll.offset_from_bottom = self.scroll.offset_from_bottom.saturating_sub(step);
    }

    /// FUG-100 — 'g' (buffer 비어 있을 때). 맨 위로 점프 = max_offset 으로.
    pub fn scroll_to_top(&mut self) {
        self.scroll.offset_from_bottom = self.scroll.max_offset();
    }

    /// FUG-100 — 'G' (buffer 비어 있을 때). 맨 아래로 점프 = offset 0 (bottom stick).
    pub fn scroll_to_bottom(&mut self) {
        self.scroll.offset_from_bottom = 0;
    }
}

/// `AssistantMessage::content` 의 `Text` / `ReasoningTrace` block 추출.
///
/// `ToolCall` block 은 *ToolStart event 가 별 자리* 라 본 view 의 text 에 표시
/// 0 (인라인 ToolCall 의 책임). 재개(R5) 자리 이름·args 복원은
/// `commit_assistant` 가 `pending_calls` 로 별도 처리.
///
/// 반환 두 번째 tuple item 은 *user-visible reasoning trace text* — `RenderedMessage::
/// Assistant.thinking` 필드 호환 보존 (struct field 정합 정정은 별 정리 자리).
fn extract_assistant_view(content: &[ContentBlock]) -> (String, Option<String>) {
    let mut text = String::new();
    let mut reasoning_trace_text = String::new();
    for block in content {
        match block {
            ContentBlock::Text(t) => text.push_str(&t.text),
            ContentBlock::ReasoningTrace(t) => reasoning_trace_text.push_str(&t.text),
            // ReasoningContext 는 opaque restoration token — TUI 렌더 부재
            // (FUG-101 design 정합).
            ContentBlock::ReasoningContext(_) => {}
            ContentBlock::ToolCall(_) => {}
        }
    }
    let reasoning_trace_opt = if reasoning_trace_text.is_empty() {
        None
    } else {
        Some(reasoning_trace_text)
    };
    (text, reasoning_trace_opt)
}

/// FUG-147 — 토큰 수를 `k` 약어로 (1000 자리 컴마 미사용). `12345` → `"12k"`,
/// `200_000` → `"200k"`.
fn fmt_k(n: u32) -> String {
    format!("{}k", n / 1000)
}

/// FUG-147 — tool args(raw JSON)에서 *주요 필드 값만* 추출 — 인라인 표시용.
///
/// 1. JSON parse 실패 / object 아님 → raw truncate fallback.
/// 2. object → tool 별 주요 필드 (bash/shell→`command`, read/write/edit→`path`
///    또는 `file_path`, 그 외→첫 string value(key 정렬 순)). 필드 부재 → raw
///    truncate. 빈 object (`{}`) → 빈 preview.
fn extract_args_preview(name: &str, raw: &str) -> String {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return truncate_summary(raw),
    };
    let Some(obj) = parsed.as_object() else {
        return truncate_summary(raw);
    };
    let value: Option<&str> = match name {
        "bash" | "shell" => obj.get("command").and_then(Value::as_str),
        "read" | "write" | "edit" => obj
            .get("path")
            .or_else(|| obj.get("file_path"))
            .and_then(Value::as_str),
        _ => obj.values().find_map(Value::as_str),
    };
    match value {
        Some(v) => truncate_summary(v),
        None if obj.is_empty() => String::new(),
        None => truncate_summary(raw),
    }
}

/// FUG-147 — tool 결과 페이로드의 1-line 요약. 다중 line 이면 `"N lines"`,
/// 단일 line 이면 문자 수 (1000 이상 `"1.2k"` 약어, 미만 `"N chars"`). 빈 결과는
/// `None` (노이즈 0).
fn summarize_result(details: &str) -> Option<String> {
    let trimmed = details.trim_end_matches('\n');
    if trimmed.is_empty() {
        return None;
    }
    let line_count = trimmed.lines().count();
    if line_count > 1 {
        return Some(format!("{line_count} lines"));
    }
    let chars = trimmed.chars().count();
    if chars >= 1000 {
        // 1234 → "1.2k" (소수 1자리, 컴마 미사용).
        let tenths = chars / 100;
        Some(format!("{}.{}k", tenths / 10, tenths % 10))
    } else {
        Some(format!("{chars} chars"))
    }
}

/// `Stop` → 사용자 노출 알림 매핑 (FUG-86, FUG-90, FUG-95).
///
/// 분류:
/// - `StreamError { msg }` / `StreamAborted` → `Error` (빨강) — LLM 호출
///   실패. 사용자가 진단할 정보 (provider msg / abort 사실) 노출.
/// - `StopAfterTurn` → `Warning` (노랑) — 운영 한도 도달. 사용자가 limit
///   증가 / 재시작 결정.
/// - `InvalidResume` → `Error` (빨강) — 빈 transcript 또는 손상된 jsonl
///   등 *진짜 invalid* (kernel A1). session-id 오타 / 디스크 손상이라
///   사용자에게 원인 노출.
/// - `ResumeIdle` → `None` (FUG-95) — *대화 자연 종료 후 재개* (마지막 =
///   Assistant) 자리. 정상 시나리오라 알림 부재. 사용자 새 입력 시 새 run
///   자연 진입.
/// - `ExternalAbort` → `None` — 사용자가 직접 cancel 한 자리 본인 의도라
///   알림 노이즈 부재.
/// - `NoToolCalls` / `AllToolsTerminate` → `None` — 정상 종료. 본 함수가
///   `Some` 반환하면 정상 응답마다 알림 표시되어 UX 망가짐 (회귀 test
///   `apply_run_ended_with_no_tool_calls_does_not_push_notice` 자리 강제).
/// - 미래 variant (`#[non_exhaustive]`) → `None` 으로 silent skip — 새 variant
///   도입 시 그 자리 task 가 본 함수 case 추가.
fn stop_to_notice(stop: &Stop) -> Option<(NoticeKind, String)> {
    match stop {
        Stop::StreamError { msg } => {
            Some((NoticeKind::Error, format!("LLM 호출 실패: {msg}")))
        }
        Stop::StreamAborted => Some((
            NoticeKind::Error,
            "LLM 스트림이 중단되었습니다.".into(),
        )),
        Stop::StopAfterTurn => Some((
            NoticeKind::Warning,
            "turn 한도에 도달했습니다.".into(),
        )),
        Stop::InvalidResume => Some((
            NoticeKind::Error,
            "Resume 실패: 마지막 메시지가 부적합합니다.".into(),
        )),
        Stop::ResumeIdle
        | Stop::ExternalAbort
        | Stop::NoToolCalls
        | Stop::AllToolsTerminate => None,
        _ => None,
    }
}

/// FUG-91 — `ToolOutcome::Err { summary }` 의 raw JSON payload 자리 사용자
/// 친화 한글 매핑.
///
/// kernel `tool_error_to_value` 가 합성한 `{"error": kind, "msg"|"name"|"reason":
/// ...}` 자리 parse → variant 별 한글 텍스트 합성. parse 실패 / unknown kind
/// 자리 raw payload 의 첫 200 자 truncate fallback (도메인 에러 / 미래
/// `#[non_exhaustive]` variant 호환).
///
/// 분류:
/// - `execution`    → `"실행 실패: {msg}"`
/// - `timeout`      → `"시간 초과"`
/// - `blocked`      → `"차단됨: {reason}"`
/// - `invalid_args` → `"인자 검증 실패: {msg}"`
/// - `not_found`    → `"등록되지 않은 tool: {name}"`
/// - `cancelled`    → `None` — 사용자 직접 cancel 자리 본인 의도라 노이즈 부재
///   (FUG-86 `ExternalAbort` 정합).
/// - parse 실패 / unknown kind → `Some(raw 첫 200 자 + …)` — 도메인 에러
///   (tool-specific JSON) / 미래 variant 호환.
fn format_tool_error(summary: &str) -> Option<String> {
    let parsed: serde_json::Value = match serde_json::from_str(summary) {
        Ok(v) => v,
        Err(_) => return Some(truncate_summary(summary)),
    };
    let kind = match parsed.get("error").and_then(serde_json::Value::as_str) {
        Some(k) => k,
        None => return Some(truncate_summary(summary)),
    };
    let field = |name: &str| {
        parsed
            .get(name)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
    };
    match kind {
        "cancelled" => None,
        "execution" => Some(format!("실행 실패: {}", field("msg"))),
        "timeout" => Some("시간 초과".into()),
        "blocked" => Some(format!("차단됨: {}", field("reason"))),
        "invalid_args" => Some(format!("인자 검증 실패: {}", field("msg"))),
        "not_found" => Some(format!("등록되지 않은 tool: {}", field("name"))),
        _ => Some(truncate_summary(summary)),
    }
}

/// FUG-91 — raw error payload 자리 첫 `SUMMARY_TRUNCATE_LIMIT` 문자 + `…`
/// fallback. char-aware (UTF-8 multibyte boundary 안전).
fn truncate_summary(s: &str) -> String {
    if s.chars().count() > SUMMARY_TRUNCATE_LIMIT {
        let truncated: String = s.chars().take(SUMMARY_TRUNCATE_LIMIT).collect();
        format!("{truncated}…")
    } else {
        s.to_string()
    }
}

/// FUG-91 — `format_tool_error` 의 raw fallback 자리 truncate 길이.
const SUMMARY_TRUNCATE_LIMIT: usize = 200;

#[cfg(test)]
mod tests_lifecycle;
#[cfg(test)]
mod tests_presentation;
