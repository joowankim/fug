//! state machine helper — MessageStart 합성 + candidate[0] 추출.
//!
//! `translate` entrypoint 가 chunk 진입 시 *처음 부르는 두 helper*. 이후의
//! parts/done 분기는 본 module 의 결과에 의존.

use fug_kernel::LlmStreamEvent;
use fug_types::MessageId;

use super::super::wire::{Candidate, Part};
use super::StreamState;

/// 첫 chunk 진입 시에 한해 `MessageStart` 합성. `state.sent_message_start`
/// 가 *전이 flag* — 이후 호출은 `None` 반환.
pub(super) fn take_message_start_if_first(
    state: &mut StreamState,
    response_id: Option<&str>,
) -> Option<LlmStreamEvent> {
    if state.sent_message_start {
        return None;
    }
    state.sent_message_start = true;
    Some(LlmStreamEvent::MessageStart {
        id: MessageId(response_id.unwrap_or_default().to_string()),
    })
}

/// M1 minimal — candidate[0] 만 사용 (multi-candidate 응답은 후속 task).
pub(super) fn extract_candidate_zero(candidates: Vec<Candidate>) -> (Vec<Part>, Option<String>) {
    candidates
        .into_iter()
        .next()
        .map(|c| (c.content.parts, c.finish_reason))
        .unwrap_or_default()
}
