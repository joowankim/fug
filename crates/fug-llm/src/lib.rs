//! fug-llm — LlmClient port impl 통합 crate.
//!
//! ground-truth § 4 외부 의존 격리 — fug-kernel / fug-types / fug-loop::chat
//! 가 reqwest / Anthropic SDK 의존 0 유지, 본 crate 가 *유일한* HTTP
//! 진입점.
//!
//! # 정책 — per-trait crate + provider sub-module
//!
//! 같은 `LlmClient` trait 을 impl 하는 provider adapter 들은 **본 crate
//! 안 형제 sub-module** (`anthropic/`, 향후 `openai/`, `bedrock/` 등)
//! 로 둔다. *Cargo feature flag* 로 provider 별 on/off:
//!
//! ```toml
//! [dependencies]
//! fug-llm = { version = "...", default-features = false, features = ["anthropic", "gemini", "openai"] }
//! ```
//!
//! `default = ["anthropic", "gemini", "openai"]` — 셋 다 default. 일부만
//! 쓰면 `default-features = false` 후 명시.
//!
//! 다른 trait (`Persistence`, `Tool` 등) 의 adapter 는 *자기 trait 의 별
//! crate* (`fug-jsonl-persister` 등). 자세히는 `concept/02-architecture.md`
//! § port / adapter 패턴 의 *Adapter crate 정책* 표.
//!
//! η-2b 시점 sub-module — `anthropic/` + `gemini/`. FUG-102 에서
//! `openai/` 추가. 각 내부 모듈 (`wire` / `request` / `stream` / `client`)
//! 은 동일 구조 — 셋을 비교하면 port 추상화가 무엇을 가리는지 자명.

#[cfg(feature = "anthropic")]
pub mod anthropic;

#[cfg(feature = "gemini")]
pub mod gemini;

#[cfg(feature = "openai")]
pub mod openai;

pub mod reasoning;
