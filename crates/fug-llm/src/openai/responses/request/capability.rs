//! FUG-104 모델 family heuristic — `include: ["reasoning.encrypted_content"]`
//! 동봉 여부를 모델 ID prefix 로 분기.
//!
//! `gpt-` / `chatgpt-` prefix 의 GPT family 가 본 field 를 받으면 OpenAI 가
//! HTTP 400 "Encrypted content is not supported with this model" 을 반환
//! (pydantic-ai #2865, hermes-agent #23450 의 동일 회귀). 본 모듈의 단일 함수
//! `is_reasoning_capable_model` 이 그 분기 키.

/// FUG-104 — 모델 ID 의 *prefix heuristic* 으로 reasoning capability 판정.
///
/// `gpt-` / `chatgpt-` prefix 는 GPT family (비-reasoning) 로 분류해 `false`
/// 반환. 그 외 (정확한 `o<digit>` o-series + 알 수 없는 prefix) 는 reasoning
/// capable 가정으로 `true` — FUG-102 default 동작과 정합 + 알 수 없는 신모델
/// 의 보수적 fall-through.
///
/// 빈 문자열 / 공백 모델 ID 도 prefix 매칭 실패로 default `true` — 실제
/// 호출에서 OpenAI 가 400 으로 거부할 수 있으나 그 거부는 `LlmError::Transport`
/// 로 자연 데이터화 (본 heuristic 책임 밖).
pub(in crate::openai::responses) fn is_reasoning_capable_model(model: &str) -> bool {
    if model.starts_with("gpt-") || model.starts_with("chatgpt-") {
        return false;
    }
    true
}
