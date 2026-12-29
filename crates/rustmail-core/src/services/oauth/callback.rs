//! Loopback callback для Authorization Code Flow (RFC 8252, spec §5).
//!
//! Listener слушает только `127.0.0.1` (IPv4 loopback) на динамическом порту
//! `:0`. `localhost` намеренно не используется: в Windows он может разрешаться
//! в `::1` или в `127.0.0.1` по-разному, а redirect URI Google должен точно
//! совпадать с фактическим адресом сокета. Обработка одноразовая: первый
//! корректный GET `/callback` (или отказ провайдера) завершает ожидание, после
//! ответа listener закрывается. Не-GET (405), чужой путь (404) и чужой Host
//! (400) получают ответ, но не считаются callback и не завершают ожидание
//! (spec §5.2: поток не считается завершённым).

use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

pub const CALLBACK_PATH: &str = "/callback";
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_REQUEST_HEAD: usize = 16 * 1024;
/// Верхняя граница чтения заголовков одного соединения, чтобы «висящий»
/// локальный клиент не блокировал ожидание настоящего callback.
const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq, Eq)]
pub enum CallbackOutcome {
    Authorized { code: String, state: String },
    Denied { state: String },
}

/// Debug скрывает `code` и `state`: они не должны попасть в лог случайным
/// `{:?}` (authorization code — одноразовый секрет).
impl fmt::Debug for CallbackOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authorized { .. } => f
                .debug_struct("Authorized")
                .field("code", &"<redacted>")
                .field("state", &"<redacted>")
                .finish(),
            Self::Denied { .. } => f
                .debug_struct("Denied")
                .field("state", &"<redacted>")
                .finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackError {
    Cancelled,
    Timeout,
    StateMismatch,
    Invalid,
    Io,
}

/// Привязанный loopback listener. Порт выбирает ОС (`127.0.0.1:0`).
pub struct LoopbackListener {
    listener: TcpListener,
    port: u16,
}

impl LoopbackListener {
    pub async fn bind() -> Result<Self, CallbackError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| CallbackError::Io)?;
        let port = listener.local_addr().map_err(|_| CallbackError::Io)?.port();
        Ok(Self { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, CALLBACK_PATH)
    }

    /// Ждёт единственный callback до `timeout` или отмены через `cancel`.
    /// Служебные запросы (не GET, не `/callback`, чужой Host) получают ответ
    /// и игнорируются; ожидание продолжается до настоящего callback.
    pub async fn wait(
        self,
        expected_state: &str,
        timeout: Duration,
        cancel: oneshot::Receiver<()>,
    ) -> Result<CallbackOutcome, CallbackError> {
        let listener = self.listener;
        let port = self.port;
        let deadline = tokio::time::Instant::now() + timeout;
        let mut cancel = cancel;
        let (stream, head) = loop {
            tokio::select! {
                biased;
                _ = &mut cancel => return Err(CallbackError::Cancelled),
                _ = tokio::time::sleep_until(deadline) => return Err(CallbackError::Timeout),
                accepted = listener.accept() => {
                    let (mut stream, _peer) = accepted.map_err(|_| CallbackError::Io)?;
                    let conn_deadline = deadline
                        .min(tokio::time::Instant::now() + CONNECTION_READ_TIMEOUT);
                    let head = match tokio::time::timeout_at(conn_deadline, read_head(&mut stream)).await {
                        Ok(Ok(head)) => head,
                        Ok(Err(_)) | Err(_) => {
                            let _ = stream.shutdown().await;
                            continue;
                        }
                    };
                    match route_request(&head, port) {
                        Route::Ignore { status, page } => {
                            let _ = tokio::time::timeout_at(
                                conn_deadline,
                                write_page(&mut stream, status, page),
                            )
                            .await;
                            let _ = stream.shutdown().await;
                            continue;
                        }
                        Route::Callback => break (stream, head),
                    }
                }
            }
        };
        // Listener закрывается до передачи ответа: повторный callback некому принять.
        drop(listener);
        handle_connection(stream, head, port, expected_state, deadline).await
    }
}

enum Route {
    Callback,
    Ignore {
        status: &'static str,
        page: &'static str,
    },
}

/// Классифицирует HTTP-запрос до разбора параметров: только GET `/callback`
/// с Host нашего loopback-порта считается callback (spec §5.2).
fn route_request(head: &str, port: u16) -> Route {
    let Some(request_line) = head.split("\r\n").next() else {
        return Route::Ignore {
            status: "400 Bad Request",
            page: "Некорректный запрос.",
        };
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Route::Ignore {
            status: "400 Bad Request",
            page: "Некорректный запрос.",
        };
    };
    if version != "HTTP/1.1" {
        return Route::Ignore {
            status: "400 Bad Request",
            page: "Некорректный запрос.",
        };
    }
    if method != "GET" {
        return Route::Ignore {
            status: "405 Method Not Allowed",
            page: "Ожидается GET.",
        };
    }
    let path = target.split_once('?').map(|(p, _)| p).unwrap_or(target);
    if path != CALLBACK_PATH {
        return Route::Ignore {
            status: "404 Not Found",
            page: "Страница не найдена.",
        };
    }
    let expected_host = format!("127.0.0.1:{port}");
    let host_ok = head.split("\r\n").skip(1).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("host") && value.trim() == expected_host
        })
    });
    if !host_ok {
        return Route::Ignore {
            status: "400 Bad Request",
            page: "Некорректный запрос.",
        };
    }
    Route::Callback
}

async fn handle_connection(
    mut stream: TcpStream,
    head: String,
    port: u16,
    expected_state: &str,
    deadline: tokio::time::Instant,
) -> Result<CallbackOutcome, CallbackError> {
    let parsed = parse_callback_request(&head, port);
    let (outcome, status, page) = match parsed {
        Err(err) => {
            let page = match err {
                CallbackError::StateMismatch => "Ошибка авторизации: параметр state не совпадает.",
                _ => "Некорректный запрос авторизации.",
            };
            (Err(err), "400 Bad Request", page)
        }
        Ok(ParsedCallback::Denied { state }) => {
            if constant_time_eq(state.as_bytes(), expected_state.as_bytes()) {
                (
                    Ok(CallbackOutcome::Denied { state }),
                    "200 OK",
                    "Доступ отклонён. Вернитесь в RustMail.",
                )
            } else {
                (
                    Err(CallbackError::StateMismatch),
                    "400 Bad Request",
                    "Ошибка авторизации: параметр state не совпадает.",
                )
            }
        }
        Ok(ParsedCallback::Authorized { code, state }) => {
            if constant_time_eq(state.as_bytes(), expected_state.as_bytes()) {
                (
                    Ok(CallbackOutcome::Authorized {
                        code,
                        state: expected_state.to_string(),
                    }),
                    "200 OK",
                    "Авторизация завершена. Можно закрыть эту вкладку и вернуться в RustMail.",
                )
            } else {
                (
                    Err(CallbackError::StateMismatch),
                    "400 Bad Request",
                    "Ошибка авторизации: параметр state не совпадает.",
                )
            }
        }
    };

    let _ = tokio::time::timeout_at(deadline, write_page(&mut stream, status, page)).await;
    let _ = stream.shutdown().await;
    outcome
}

async fn read_head(stream: &mut TcpStream) -> Result<String, CallbackError> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| CallbackError::Io)?;
        if n == 0 {
            return Err(CallbackError::Invalid);
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST_HEAD {
            return Err(CallbackError::Invalid);
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            buf.truncate(pos);
            return String::from_utf8(buf).map_err(|_| CallbackError::Invalid);
        }
    }
}

async fn write_page(stream: &mut TcpStream, status: &str, text: &str) -> std::io::Result<()> {
    let html = format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\"><title>RustMail</title></head><body><p>{text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

#[derive(Debug)]
enum ParsedCallback {
    Authorized { code: String, state: String },
    Denied { state: String },
}

fn parse_callback_request(head: &str, port: u16) -> Result<ParsedCallback, CallbackError> {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(CallbackError::Invalid)?;
    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or(CallbackError::Invalid)?;
    let target = parts.next().ok_or(CallbackError::Invalid)?;
    let version = parts.next().ok_or(CallbackError::Invalid)?;
    if method != "GET" || version != "HTTP/1.1" || parts.next().is_some() {
        return Err(CallbackError::Invalid);
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    if path != CALLBACK_PATH {
        return Err(CallbackError::Invalid);
    }

    // Host обязан указывать на наш loopback-порт (защита от DNS rebinding).
    let expected_host = format!("127.0.0.1:{port}");
    let mut host_seen = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                if value.trim() != expected_host {
                    return Err(CallbackError::Invalid);
                }
                host_seen = true;
            }
        }
    }
    if !host_seen {
        return Err(CallbackError::Invalid);
    }

    parse_query(query)
}

fn parse_query(query: &str) -> Result<ParsedCallback, CallbackError> {
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;
    let mut scope_seen = false;

    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key)?;
        let value = percent_decode(raw_value)?;
        match key.as_str() {
            "code" => {
                if code.replace(value).is_some() {
                    return Err(CallbackError::Invalid);
                }
            }
            "state" => {
                if state.replace(value).is_some() {
                    return Err(CallbackError::Invalid);
                }
            }
            "error" => {
                if error.replace(value).is_some() {
                    return Err(CallbackError::Invalid);
                }
            }
            "error_description" | "error_uri" => {}
            // Дополнительные параметры, которые Google добавляет к redirect
            // (scope, iss, authuser, prompt, hd). Они не участвуют в обмене
            // кода и не ослабляют проверку state; неизвестные отклоняются.
            "scope" => scope_seen = true,
            "iss" | "authuser" | "prompt" | "hd" => {}
            _ => return Err(CallbackError::Invalid),
        }
    }
    let _ = scope_seen;
    let state = state.ok_or(CallbackError::Invalid)?;
    if state.is_empty() {
        return Err(CallbackError::Invalid);
    }
    match (code, error) {
        (Some(code), None) if !code.is_empty() => Ok(ParsedCallback::Authorized { code, state }),
        (None, Some(_error)) if !_error.is_empty() => Ok(ParsedCallback::Denied { state }),
        _ => Err(CallbackError::Invalid),
    }
}

fn percent_decode(raw: &str) -> Result<String, CallbackError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(CallbackError::Invalid);
                }
                let hi = hex(bytes[i + 1]).ok_or(CallbackError::Invalid)?;
                let lo = hex(bytes[i + 2]).ok_or(CallbackError::Invalid)?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| CallbackError::Invalid)
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Сравнение state без раннего выхода по длине совпавшего префикса.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const PORT: u16 = 53682;

    fn head(request_line: &str, host: Option<&str>) -> String {
        match host {
            Some(host) => format!("{request_line}\r\nHost: {host}"),
            None => request_line.to_string(),
        }
    }

    fn get(query: &str) -> String {
        head(
            &format!("GET /callback?{query} HTTP/1.1"),
            Some(&format!("127.0.0.1:{PORT}")),
        )
    }

    #[test]
    fn parses_authorized_callback() {
        let parsed =
            parse_callback_request(&get("code=4%2F0Abc&state=st-1&scope=email"), PORT).unwrap();
        match parsed {
            ParsedCallback::Authorized { code, state } => {
                assert_eq!(code, "4/0Abc");
                assert_eq!(state, "st-1");
            }
            _ => panic!("ожидался Authorized"),
        }
    }

    #[test]
    fn parses_google_callback_with_extra_parameters() {
        let query = "code=4%2F0Abc&state=st-1&scope=openid+email+profile\
            &iss=https%3A%2F%2Faccounts.google.com&authuser=0&prompt=consent";
        let parsed = parse_callback_request(&get(query), PORT).unwrap();
        match parsed {
            ParsedCallback::Authorized { code, state } => {
                assert_eq!(code, "4/0Abc");
                assert_eq!(state, "st-1");
            }
            _ => panic!("ожидался Authorized"),
        }
        let denied = parse_callback_request(
            &get("error=access_denied&state=st-2&iss=https%3A%2F%2Faccounts.google.com&authuser=0"),
            PORT,
        )
        .unwrap();
        assert!(matches!(denied, ParsedCallback::Denied { state } if state == "st-2"));
    }

    #[test]
    fn google_callback_still_requires_valid_state_and_core_parameters() {
        for query in [
            "state=st-1&scope=openid+email+profile&iss=https%3A%2F%2Faccounts.google.com&authuser=0&prompt=consent",
            "code=4%2F0Abc&scope=openid+email+profile&iss=https%3A%2F%2Faccounts.google.com&authuser=0&prompt=consent",
            "code=4%2F0Abc&state=st-1&iss=https%3A%2F%2Faccounts.google.com&authuser=0&prompt=consent&extra=1",
            "code=4%2F0Abc&state=st-1&code=other&iss=https%3A%2F%2Faccounts.google.com",
            "code=4%2F0Abc&state=st-1&error=access_denied&prompt=consent",
        ] {
            assert_eq!(
                parse_callback_request(&get(query), PORT).unwrap_err(),
                CallbackError::Invalid,
                "должен быть отклонён: {query}"
            );
        }
    }

    #[test]
    fn parses_denied_callback() {
        let parsed = parse_callback_request(
            &get("error=access_denied&error_description=user+cancelled&state=st-2"),
            PORT,
        )
        .unwrap();
        match parsed {
            ParsedCallback::Denied { state } => assert_eq!(state, "st-2"),
            _ => panic!("ожидался Denied"),
        }
    }

    #[test]
    fn rejects_unexpected_path_or_host() {
        let wrong_path = head(
            "GET /other?code=a&state=b HTTP/1.1",
            Some(&format!("127.0.0.1:{PORT}")),
        );
        assert_eq!(
            parse_callback_request(&wrong_path, PORT).unwrap_err(),
            CallbackError::Invalid
        );
        let no_host = head("GET /callback?code=a&state=b HTTP/1.1", None);
        assert_eq!(
            parse_callback_request(&no_host, PORT).unwrap_err(),
            CallbackError::Invalid
        );
        let evil_host = head(
            "GET /callback?code=a&state=b HTTP/1.1",
            Some("localhost:53682"),
        );
        assert_eq!(
            parse_callback_request(&evil_host, PORT).unwrap_err(),
            CallbackError::Invalid
        );
        let other_port = head("GET /callback?code=a&state=b HTTP/1.1", Some("127.0.0.1:1"));
        assert_eq!(
            parse_callback_request(&other_port, PORT).unwrap_err(),
            CallbackError::Invalid
        );
    }

    #[test]
    fn rejects_post_and_unknown_parameters() {
        let post = head(
            "POST /callback?code=a&state=b HTTP/1.1",
            Some(&format!("127.0.0.1:{PORT}")),
        );
        assert_eq!(
            parse_callback_request(&post, PORT).unwrap_err(),
            CallbackError::Invalid
        );
        for query in [
            "code=a&state=b&extra=1",
            "code=a",
            "state=b",
            "code=a&code=b&state=c",
            "code=a&state=b&state=c",
            "code=a&error=access_denied&state=b",
            "code=&state=b",
            "error=&state=b",
            "code=a&state=",
            "code=%zz&state=b",
        ] {
            assert_eq!(
                parse_callback_request(&get(query), PORT).unwrap_err(),
                CallbackError::Invalid,
                "должен быть отклонён: {query}"
            );
        }
    }

    async fn send(port: u16, raw: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(raw.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn wait_accepts_valid_callback_and_closes_listener() {
        let listener = LoopbackListener::bind().await.unwrap();
        let port = listener.port();
        assert!(listener.redirect_uri().starts_with("http://127.0.0.1:"));
        assert!(listener.redirect_uri().ends_with("/callback"));
        let (_tx, cancel) = oneshot::channel();
        let server = tokio::spawn(listener.wait("state-ok", Duration::from_secs(5), cancel));
        let response = send(
            port,
            &format!(
                "GET /callback?code=the-code&state=state-ok HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("no-store"));
        match server.await.unwrap().unwrap() {
            CallbackOutcome::Authorized { code, state } => {
                assert_eq!(code, "the-code");
                assert_eq!(state, "state-ok");
            }
            _ => panic!("ожидался Authorized"),
        }
        // Listener закрыт: повторный callback уже некому принять.
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn wait_rejects_wrong_state_and_denied_with_wrong_state() {
        for query in ["code=c&state=wrong", "error=access_denied&state=wrong"] {
            let listener = LoopbackListener::bind().await.unwrap();
            let port = listener.port();
            let (_tx, cancel) = oneshot::channel();
            let server = tokio::spawn(listener.wait("expected", Duration::from_secs(5), cancel));
            let response = send(
                port,
                &format!("GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            )
            .await;
            assert!(response.starts_with("HTTP/1.1 400 Bad Request"));
            assert_eq!(
                server.await.unwrap().unwrap_err(),
                CallbackError::StateMismatch
            );
        }
    }

    #[tokio::test]
    async fn wait_reports_user_denied() {
        let listener = LoopbackListener::bind().await.unwrap();
        let port = listener.port();
        let (_tx, cancel) = oneshot::channel();
        let server = tokio::spawn(listener.wait("expected", Duration::from_secs(5), cancel));
        let response = send(
            port,
            &format!(
                "GET /callback?error=access_denied&state=expected HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(matches!(
            server.await.unwrap().unwrap(),
            CallbackOutcome::Denied { state } if state == "expected"
        ));
    }

    #[tokio::test]
    async fn wait_times_out() {
        let listener = LoopbackListener::bind().await.unwrap();
        let (_tx, cancel) = oneshot::channel();
        let err = listener
            .wait("expected", Duration::from_millis(50), cancel)
            .await
            .unwrap_err();
        assert_eq!(err, CallbackError::Timeout);
    }

    #[tokio::test]
    async fn wait_is_cancelled_by_user() {
        let listener = LoopbackListener::bind().await.unwrap();
        let (tx, cancel) = oneshot::channel();
        let server = tokio::spawn(listener.wait("expected", Duration::from_secs(60), cancel));
        tx.send(()).unwrap();
        assert_eq!(server.await.unwrap().unwrap_err(), CallbackError::Cancelled);
    }

    #[tokio::test]
    async fn unrelated_404_and_wrong_method_405_do_not_finish_wait() {
        let listener = LoopbackListener::bind().await.unwrap();
        let port = listener.port();
        let (_tx, cancel) = oneshot::channel();
        let server = tokio::spawn(listener.wait("state-ok", Duration::from_secs(5), cancel));

        let not_found = send(
            port,
            &format!("GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert!(not_found.starts_with("HTTP/1.1 404 Not Found"));

        let post = send(
            port,
            &format!(
                "POST /callback?code=x&state=state-ok HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        )
        .await;
        assert!(post.starts_with("HTTP/1.1 405 Method Not Allowed"));

        let wrong_host = send(
            port,
            "GET /callback?code=x&state=state-ok HTTP/1.1\r\nHost: evil.example:80\r\n\r\n",
        )
        .await;
        assert!(wrong_host.starts_with("HTTP/1.1 400 Bad Request"));

        assert!(!server.is_finished());
        let response = send(
            port,
            &format!(
                "GET /callback?code=real&state=state-ok HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        match server.await.unwrap().unwrap() {
            CallbackOutcome::Authorized { code, state } => {
                assert_eq!(code, "real");
                assert_eq!(state, "state-ok");
            }
            _ => panic!("ожидался Authorized"),
        }
    }
}
