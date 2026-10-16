//! Wire 모듈 회귀 test — 책임별 sub-module 진입.
//!
//! - `request` — request body 직렬화 + round-trip.
//! - `config` — generation/thinking config 직렬화.
//! - `response` — stream chunk / response body deserialize.
//! - `error` — error envelope deserialize.

mod config;
mod error;
mod request;
mod response;
