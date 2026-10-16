//! OpenAI OAuth endpoint + client identity 상수 (FUG-130).
//!
//! FUG-127 refresh 흐름이 `refresh.rs` 안 `pub(super) const` 로 보유하던
//! `TOKEN_ENDPOINT` / `CLIENT_ID` 를 *외부* (fug-chat-cli 의 login flow,
//! FUG-130) 도 reference 하도록 본 sub-module 로 추출 + `pub` 승격.
//! 두 흐름 (refresh + login) 이 *단일 출처* 의 OAuth 정체성 공유.
//!
//! 값은 OpenAI 공식 codex CLI 의 상수 그대로 — codex CLI 가 발급한 token
//! 의 refresh 와 호환 + login flow 도 동일 client_id 로 등록한 token 발급.

/// OAuth Authorization Code grant 의 사용자 진입 URL (FUG-130 browser flow).
/// `?response_type=code&client_id=...&redirect_uri=...&state=...&code_challenge=...&code_challenge_method=S256&scope=...`
/// 형태로 query 부착 후 browser open.
pub const AUTHORIZE_ENDPOINT: &str = "https://auth.openai.com/oauth/authorize";

/// OAuth token endpoint — `refresh_token` grant (FUG-127) + `authorization_code`
/// grant (FUG-130 browser flow) + `urn:ietf:params:oauth:grant-type:device_code`
/// grant (FUG-130 device flow) 세 흐름의 공통 POST 자리.
pub const TOKEN_ENDPOINT: &str = "https://auth.openai.com/oauth/token";

/// OAuth Device Authorization grant 의 device code 발급 endpoint
/// (FUG-130 device flow). `POST` with `client_id` + `scope` → `device_code` +
/// `user_code` + `verification_uri` 반환.
pub const DEVICE_CODE_ENDPOINT: &str = "https://auth.openai.com/oauth/device/code";

/// OAuth client_id — codex CLI 의 상수 (`AppId`). ChatGPT subscription 의
/// 공식 codex 4종 app 식별. fug 가 이 값을 빌려 사용 — codex CLI 가 발급한
/// token 과의 refresh 호환 + login flow 의 등록 자리.
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// OAuth scope — OpenID Connect 표준 3 scope. ChatGPT subscription token 의
/// id_token 의 claim 진입 (account_id 추출 — FUG-130 D10) + 일반 인증 자리.
pub const SCOPE: &str = "openid profile email";
