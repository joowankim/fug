//! TCP listener + minimal HTTP handler — browser flow 의 callback 수신 자리.
//!
//! 책임:
//! - [`bind_loopback_listener`] — `127.0.0.1:0` ephemeral port bind (D7).
//! - [`await_callback`] — listener 5분 timeout 안 `GET /auth/callback` 매칭
//!   + state 검증 + code 추출. favicon 등 다른 path 는 404 + listener 유지.
//!
//! `super::oauth` (URL / token exchange) 와 책임 분리 — 본 모듈은 *TCP +
//! HTTP* 한정. callback query 의 의미 매개 추출은 [`super::params`].

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::time::Instant;

use crate::error::{AppError, Result};
use crate::openai_login::state::OauthState;

use super::CALLBACK_PATH;
use super::params::{CallbackParams, extract_callback_params};

/// `127.0.0.1:0` 에 listener bind — kernel 가 ephemeral port 할당. loopback
/// 한정으로 외부 host 의 callback 차단 (D7 정합).
pub async fn bind_loopback_listener() -> Result<TcpListener> {
    TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| AppError::OpenAiLogin {
            cause: format!(
                "loopback listener bind 실패: {e}. `--device` flag 로 device-code \
                 flow 진입 권장."
            ),
        })
}

/// listener accept 흐름 — `GET /auth/callback?code=...&state=...` 매칭 자리만
/// code 반환. 다른 path 는 404 + listener 유지. state mismatch / `error`
/// param 진입 시 즉시 fail (CSRF / 사용자 거부).
pub async fn await_callback(
    listener: TcpListener,
    expected_state: &OauthState,
    timeout: Duration,
) -> Result<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut stream = accept_with_deadline(&listener, deadline, timeout).await?;
        if let Some(code) = handle_one_callback(&mut stream, expected_state).await? {
            return Ok(code);
        }
    }
}

/// listener 의 *한 connection* 만 accept — deadline 초과 시 timeout error,
/// accept 자체 실패 시 정합 error 변환.
async fn accept_with_deadline(
    listener: &TcpListener,
    deadline: Instant,
    timeout: Duration,
) -> Result<tokio::net::TcpStream> {
    match tokio::time::timeout_at(deadline, listener.accept()).await {
        Ok(Ok((stream, _addr))) => Ok(stream),
        Ok(Err(e)) => Err(AppError::OpenAiLogin {
            cause: format!("listener accept 실패: {e}"),
        }),
        Err(_) => Err(AppError::OpenAiLogin {
            cause: format!(
                "OAuth callback {} 안 부재 — browser 안 인증 진행 또는 \
                 `--device` 으로 다시 시도",
                format_duration(timeout),
            ),
        }),
    }
}

/// 한 connection 의 HTTP request 처리. 반환 분기:
/// - `Ok(Some(code))` — 정상 callback, code 추출. 호출자가 `await_callback`
///   loop 탈출.
/// - `Ok(None)` — callback 외 path (favicon.ico 등) — listener 유지 자리.
/// - `Err(OpenAiLogin)` — state mismatch / OAuth error / code 부재 등 즉시
///   fail 자리 (CSRF / 사용자 거부).
async fn handle_one_callback(
    stream: &mut tokio::net::TcpStream,
    expected_state: &OauthState,
) -> Result<Option<String>> {
    let request_line = read_request_line(stream).await?;
    let Some(request_target) = parse_get_target(&request_line) else {
        write_http_response(stream, 400, "Bad Request", "잘못된 요청 — GET 한정").await;
        return Ok(None);
    };
    if !request_target.starts_with(CALLBACK_PATH) {
        write_http_response(stream, 404, "Not Found", "OAuth callback 경로 부재").await;
        return Ok(None);
    }
    let query = request_target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let extracted = extract_callback_params(query);
    finalize_callback(stream, extracted, expected_state).await
}

/// `(oauth_error 부재) → (state 일치) → (code 존재)` 3 가드 순서로 callback
/// 정합 판단. 각 분기에서 HTTP response 작성 후 Result 반환.
async fn finalize_callback(
    stream: &mut tokio::net::TcpStream,
    params: CallbackParams,
    expected_state: &OauthState,
) -> Result<Option<String>> {
    if let Some(err) = params.oauth_error {
        write_http_response(
            stream,
            400,
            "Bad Request",
            "OpenAI 측 인증 거부 — 터미널 에러 메시지 확인",
        )
        .await;
        return Err(AppError::OpenAiLogin {
            cause: format!("OAuth error 응답: {err}"),
        });
    }
    let state_value = params.state.unwrap_or_default();
    if !expected_state.matches(&state_value) {
        write_http_response(
            stream,
            400,
            "Bad Request",
            "state mismatch — CSRF 의심. 다시 시도.",
        )
        .await;
        return Err(AppError::OpenAiLogin {
            cause: "OAuth callback state mismatch (CSRF 의심) — 다시 시도".into(),
        });
    }
    let Some(code) = params.code else {
        write_http_response(stream, 400, "Bad Request", "code query 부재").await;
        return Err(AppError::OpenAiLogin {
            cause: "OAuth callback 의 code query 부재".into(),
        });
    };
    write_http_response(
        stream,
        200,
        "OK",
        "인증 완료 — 이 browser 창을 닫고 터미널로 돌아가세요.",
    )
    .await;
    Ok(Some(code))
}

/// HTTP request 의 첫 줄 (request-line) 만 추출. body 는 무시.
async fn read_request_line(stream: &mut tokio::net::TcpStream) -> Result<String> {
    let mut buf = [0u8; 8192];
    let mut accumulated = Vec::new();
    loop {
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|e| AppError::OpenAiLogin {
                cause: format!("listener read: {e}"),
            })?;
        if n == 0 {
            break;
        }
        accumulated.extend_from_slice(&buf[..n]);
        if accumulated.windows(2).any(|w| w == b"\r\n") {
            break;
        }
        if accumulated.len() > 16 * 1024 {
            return Err(AppError::OpenAiLogin {
                cause: "callback request line 16KB 초과 — 잘못된 요청".into(),
            });
        }
    }
    let text = String::from_utf8_lossy(&accumulated);
    let line = text
        .lines()
        .next()
        .ok_or_else(|| AppError::OpenAiLogin {
            cause: "callback request line 부재".into(),
        })?
        .to_string();
    Ok(line)
}

/// `GET <target> HTTP/1.1` 자리에서 `<target>` 추출. method 가 GET 외 또는
/// 형식 불일치 시 `None`.
fn parse_get_target(line: &str) -> Option<String> {
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method != "GET" {
        return None;
    }
    Some(target.to_string())
}

/// HTTP response 작성 — body 는 UTF-8 plain text. Connection: close 부착으로
/// browser 가 자체 retry 안 함.
async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    status_text: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status} {status_text}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len(),
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 {
        format!("{}분", secs / 60)
    } else {
        format!("{}초", secs)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpStream;

    use super::*;

    #[tokio::test]
    async fn bind_loopback_listener_returns_listener_on_loopback_ephemeral_port() {
        // act
        let listener = bind_loopback_listener().await.expect("loopback bind");
        let addr = listener.local_addr().expect("addr");

        // assert — 127.0.0.1 + non-zero port (kernel 할당).
        assert_eq!("127.0.0.1", addr.ip().to_string());
        assert!(addr.port() > 0);
    }

    #[tokio::test]
    async fn await_callback_returns_code_for_matching_state_and_callback_path() {
        // arrange
        let listener = bind_loopback_listener().await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let state = OauthState::generate();
        let state_str = state.as_str().to_string();

        // act — separate task 가 GET 진입.
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
                .await
                .expect("connect");
            let request = format!(
                "GET /auth/callback?code=auth-code-1&state={state_str} HTTP/1.1\r\n\
                 Host: 127.0.0.1\r\n\
                 \r\n",
            );
            stream.write_all(request.as_bytes()).await.expect("write");
            let _ = stream.shutdown().await;
        });

        let code = await_callback(listener, &state, Duration::from_secs(5))
            .await
            .expect("정상 callback");

        client.await.expect("client task");

        // assert
        assert_eq!("auth-code-1", code);
    }

    #[tokio::test]
    async fn await_callback_returns_state_mismatch_error_when_callback_state_differs() {
        // arrange
        let listener = bind_loopback_listener().await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let state = OauthState::generate();

        // act — tampered state (다른 값).
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
                .await
                .expect("connect");
            let request =
                "GET /auth/callback?code=any&state=TAMPERED-STATE HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_string();
            stream.write_all(request.as_bytes()).await.expect("write");
            let _ = stream.shutdown().await;
        });
        let err = await_callback(listener, &state, Duration::from_secs(5))
            .await
            .expect_err("state mismatch → Err");
        client.await.expect("client");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("state mismatch"));
                assert!(cause.contains("CSRF"));
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn await_callback_returns_login_error_when_callback_carries_oauth_error_param() {
        // arrange — OpenAI 측 거부 (`error=access_denied`).
        let listener = bind_loopback_listener().await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let state = OauthState::generate();
        let state_str = state.as_str().to_string();

        // act
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
                .await
                .expect("connect");
            let request = format!(
                "GET /auth/callback?error=access_denied&state={state_str} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            stream.write_all(request.as_bytes()).await.expect("write");
            let _ = stream.shutdown().await;
        });
        let err = await_callback(listener, &state, Duration::from_secs(5))
            .await
            .expect_err("OAuth error → Err");
        client.await.expect("client");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => assert!(cause.contains("access_denied")),
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn await_callback_returns_timeout_error_when_no_connection_arrives() {
        // arrange — listener 만 + 짧은 timeout. 외부 client 진입 0.
        let listener = bind_loopback_listener().await.expect("bind");
        let state = OauthState::generate();

        // act — 200ms timeout 정확.
        let err = await_callback(listener, &state, Duration::from_millis(200))
            .await
            .expect_err("timeout → Err");

        // assert
        match err {
            AppError::OpenAiLogin { cause } => {
                assert!(cause.contains("부재") || cause.contains("callback"))
            }
            other => panic!("expected OpenAiLogin, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn await_callback_keeps_listening_when_first_request_is_unrelated_path() {
        // arrange — D7 정합 — favicon.ico 등 callback 외 path 받으면 404 +
        // listener 유지 (다음 connection 의 GET /auth/callback 까지).
        let listener = bind_loopback_listener().await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let state = OauthState::generate();
        let state_str = state.as_str().to_string();

        // act — 첫 request = /favicon.ico, 두 번째 = /auth/callback.
        let client = tokio::spawn(async move {
            // 1st: favicon.
            let mut s1 = TcpStream::connect(format!("127.0.0.1:{port}"))
                .await
                .expect("connect 1");
            s1.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await
                .expect("write favicon");
            let _ = s1.shutdown().await;
            // 2nd: real callback.
            let mut s2 = TcpStream::connect(format!("127.0.0.1:{port}"))
                .await
                .expect("connect 2");
            let request = format!(
                "GET /auth/callback?code=after-favicon&state={state_str} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            s2.write_all(request.as_bytes()).await.expect("write callback");
            let _ = s2.shutdown().await;
        });

        let code = await_callback(listener, &state, Duration::from_secs(5))
            .await
            .expect("정상 callback (favicon skip 후)");
        client.await.expect("client task");

        // assert
        assert_eq!("after-favicon", code);
    }
}
