//! θ-2a (FUG-34) 회귀 가드 — `PersistErrorHandler` / `EprintlnHandler` 가
//! fug-kernel 으로 흡수된 후에도 *chat-loop 의 외부 import path*
//! `use fug_loop::chat::{PersistErrorHandler, EprintlnHandler}` 가 *문자 동일*
//! 컴파일/통과 (re-export 보존 회귀).
//!
//! 외부 사용자가 *자작 PersistErrorHandler impl 작성* + `.persist_error_handler(...)`
//! 빌더 메서드 주입 패턴 컴파일 OK 자체가 본 테스트의 의미.

use fug_loop::chat::{EprintlnHandler, IdleChat, PersistErrorHandler};
use fug_kernel::EmptyLlm;
use fug_types::NoCustom;

/// 사용자 자작 PersistErrorHandler impl — *chat-loop 의 외부 import path* 만으로
/// trait 구현 + builder 주입 가능 확인.
struct UserHandler;

impl PersistErrorHandler for UserHandler {
    fn handle(&self, _error: &(dyn std::error::Error + Send + Sync)) {
        // no-op — 컴파일 통과 자체가 본 테스트의 검증.
    }
}

#[tokio::test]
async fn user_persist_error_handler_via_chat_mode_reexport_compiles_and_builds() {
    // arrange + act — chat-loop 의 re-export 경로로 trait import + impl 주입.
    let _idle: IdleChat<NoCustom> = IdleChat::<NoCustom>::builder()
        .llm(EmptyLlm)
        .persist_error_handler(UserHandler)
        .build()
        .await;

    // assert — 도달 = re-export path 유효 + trait 시그니처 보존 + builder 메서드 보존.
}

#[test]
fn eprintln_handler_via_chat_mode_reexport_is_constructible() {
    // arrange + act — `fug_loop::chat::EprintlnHandler` 가 *구조체로 직접 생성 가능*.
    let _handler = EprintlnHandler;

    // assert — 도달 = re-export 가 type 도 함께 노출.
}
