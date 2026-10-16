//! `PersistErrorHandler` 테스트 fixture.
//!
//! θ-2a (FUG-34) 추출 — η-2c 시점 chat-mode 사본, task-mode 도입 시점에 *두
//! 번째 사용자* 등장하여 fug-kernel testing 으로 흡수. loop 측 통합 테스트가
//! `Persister::save` 실패 시 handler 호출 회귀 검증할 때 공통 사용.

use std::sync::{Arc, Mutex};

use crate::persist_error::PersistErrorHandler;

/// `PersistErrorHandler` 의 *호출된 에러 메시지 capture* fixture.
///
/// `new()` 가 `(handler, captured)` 쌍 반환 — handler 는 builder 에 *move*,
/// captured 는 테스트가 보관하여 호출 후 확인.
///
/// # 예시
///
/// ```
/// use fug_kernel::testing::CaptureHandler;
/// use fug_kernel::PersistErrorHandler;
///
/// let (handler, captured) = CaptureHandler::new();
/// let err: Box<dyn std::error::Error + Send + Sync> = "disk full".into();
/// handler.handle(&*err);
///
/// let messages = captured.lock().expect("poisoned");
/// assert_eq!(1, messages.len());
/// assert_eq!("disk full", messages[0]);
/// ```
pub struct CaptureHandler {
    captured: Arc<Mutex<Vec<String>>>,
}

impl CaptureHandler {
    /// 새 핸들러 + capture 참조. handler 는 builder 에 *move*, capture 참조는
    /// 테스트가 보관.
    pub fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                captured: captured.clone(),
            },
            captured,
        )
    }
}

impl PersistErrorHandler for CaptureHandler {
    fn handle(&self, error: &(dyn std::error::Error + Send + Sync)) {
        self.captured
            .lock()
            .expect("CaptureHandler mutex poisoned")
            .push(error.to_string());
    }
}
