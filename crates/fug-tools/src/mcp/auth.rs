//! MCP HTTP transport 의 인증 모듈 (FUG-62).
//!
//! [`McpAuth::Bearer`] 는 정적 token 을 그대로 `Authorization: Bearer <token>`
//! header 로 부착한다. [`McpAuth::OAuth2`] 는 `client_credentials` grant (M7)
//! 로 token endpoint 에서 access token 을 가져온 뒤 같은 header 로 부착한다.
//! token cache / refresh 는 *connect 시점 1회 fetch* 로 단순화 — M1 안에서는
//! *static fetch* 만, 만료 자동 refresh 는 Future Work.
//!
//! # M7 — OAuth2 client_credentials 한정
//!
//! `authorization_code` (사용자 브라우저 흐름) 는 Future Work. 사용자
//! application 이 자체 token fetch 후 [`McpAuth::Bearer`] 로 변환해 합류하는
//! 흐름도 자연스럽다.

use oauth2::basic::BasicClient;
use oauth2::reqwest::Client as OAuthHttpClient;
use oauth2::{
    ClientId, ClientSecret, EndpointNotSet, EndpointSet, Scope, TokenResponse, TokenUrl,
};

use super::config::{McpAuth, OAuth2Config};
use super::error::McpError;

/// 인증 설정으로부터 *static bearer token* 을 도출한다.
///
/// - `Bearer { token }` → token 그대로 반환.
/// - `OAuth2(cfg)` → token endpoint 에 client_credentials grant POST + access
///   token 추출.
///
/// 호출 시점은 [`super::server::McpServer::connect`] 안 1회 — 결과 token 은
/// `StreamableHttpClientTransportConfig::auth_header(...)` 에 부착되어 이후 모든
/// MCP request 의 `Authorization` header 로 사용된다. token 만료 자동 refresh
/// 는 Future Work — rmcp 자체의 `reinit_on_expired_session` 메커니즘이 호출자
/// 측 회복을 일부 흡수한다.
pub(crate) async fn resolve_bearer_token(auth: &McpAuth) -> Result<String, McpError> {
    match auth {
        McpAuth::Bearer { token } => Ok(token.clone()),
        McpAuth::OAuth2(cfg) => fetch_client_credentials_token(cfg).await,
    }
}

async fn fetch_client_credentials_token(cfg: &OAuth2Config) -> Result<String, McpError> {
    let token_url = TokenUrl::new(cfg.token_url.clone()).map_err(|err| {
        McpError::Auth(format!(
            "invalid OAuth2 token_url '{}': {err}",
            cfg.token_url
        ))
    })?;

    // client_credentials grant 는 auth_uri 가 의미 없음 — placeholder URL 도
    // 지정하지 않고 `set_auth_uri` 도 호출하지 않는다. oauth2 5.0 의 typestate
    // (EndpointNotSet / EndpointSet) 안에서 token endpoint 만 set 한다.
    let client: BasicClient<EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet> =
        BasicClient::new(ClientId::new(cfg.client_id.clone()))
            .set_client_secret(ClientSecret::new(cfg.client_secret.clone()))
            .set_token_uri(token_url);

    // SSRF 보호 — redirects 비활성. oauth2 README 의 권고 정합.
    let http_client = OAuthHttpClient::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| McpError::Auth(format!("OAuth2 HTTP client build: {err}")))?;

    let mut request = client.exchange_client_credentials();
    for scope in &cfg.scopes {
        request = request.add_scope(Scope::new(scope.clone()));
    }

    let response = request
        .request_async(&http_client)
        .await
        .map_err(|err| McpError::Auth(format!("OAuth2 client_credentials request: {err}")))?;

    Ok(response.access_token().secret().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bearer_variant_returns_static_token() {
        // Arrange
        let auth = McpAuth::Bearer {
            token: "static-token".into(),
        };

        // Act
        let token = resolve_bearer_token(&auth).await.expect("static bearer");

        // Assert
        assert_eq!("static-token", token);
    }

    #[tokio::test]
    async fn oauth2_invalid_token_url_returns_auth_error() {
        // Arrange — token_url 에 invalid URL 지정.
        let cfg = OAuth2Config::new("not a url", "client", "secret");
        let auth = McpAuth::OAuth2(cfg);

        // Act
        let err = resolve_bearer_token(&auth)
            .await
            .expect_err("invalid URL");

        // Assert
        assert!(matches!(err, McpError::Auth(ref msg) if msg.contains("token_url")));
    }
}
