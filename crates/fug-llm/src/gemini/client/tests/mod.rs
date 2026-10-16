//! `gemini::client` 단위 test — 책임별 sub-module.
//!
//! production 책임 (builder typestate / client + impl LlmClient / transport
//! helpers) 과 1:1 매핑.

mod builder;
mod client;
mod transport;
