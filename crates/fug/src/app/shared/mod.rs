//! app layer 의 *공유 조립 helper* (chat·task 진입 양쪽 사용, FUG-143 D10).
//!
//! - `llm` / `llm_error` — multi-provider LLM client 구성 + 실패 표면
//!   (FUG-141 추출 → FUG-146 흡수, crate 내부 전용 `pub(crate)`)
//! - `pick` — `CLI > config > default` 우선순위 (primitive 인자, FUG-143 M6)
//! - `session` — `SessionPaths` resolve + `generate_session_id(prefix)`
//! - `mcp` — MCP config 발견 + 병렬 spawn + register orchestration
//!   (FUG-69 추출 → FUG-142 로 `fug-app-mcp` crate 흡수, generic over `RegisterErased`)
//! - `defaults` — default 4 tool 등록 (registry 타입별 2 fn)
//! - `test_support` — `#[cfg(test)]` Cli/Args fixture (D12)

pub mod defaults;
pub(crate) mod llm;
pub(crate) mod llm_error;
pub mod mcp;
pub mod pick;
pub mod session;

#[cfg(test)]
pub mod test_support;
