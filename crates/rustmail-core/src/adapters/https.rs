//! Минимальный HTTPS-клиент для RFC 8058 One-Click отписки.
//!
//! Готового HTTP-компонента с нужной политикой в проекте нет (`reqwest` в
//! графе зависимостей отсутствует), поэтому используется тот же TLS-стек
//! `rustls` + `webpki-roots`, что и в IMAP-адаптере. Клиент намеренно узкий:
//! только POST на `https://`, без cookie, авторизации и прокси.
//!
//! Защита от SSRF:
//! - только схема `https`, без userinfo;
//! - хост-литерал IP, `localhost` и односоставные имена запрещены;
//! - DNS разрешается один раз на каждый запрос; все адреса обязаны быть
//!   публичными (не loopback/private/link-local и т.п.), иначе запрос не
//!   выполняется;
//! - TCP-соединение идёт на уже проверенный IP, а TLS-проверка имени идёт по
//!   исходному имени хоста — повторного DNS-запроса (DNS rebinding) нет.
//!
//! Редиректы (этап 6.7.1):
//! - 3xx не считается успехом; POST повторно на исходный адрес не уходит;
//! - следование возможно ровно на один шаг и только если ответ 307/308
//!   (метод POST сохраняется), `Location` ведёт на тот же хост и тот же порт
//!   по `https`, без userinfo и управляющих символов;
//! - перед вторым запросом цель заново проходит `parse_target`, проверку
//!   публичных IP и TLS; cookie и авторизация не передаются;
//! - переход на `http`, на другой домен, на другой порт, 301/302/303 или
//!   цепочка редиректов — отказ без повторного POST.
//!
//! URL, путь, query и токены не попадают в сообщения об ошибках и логи:
//! наружу отдаются только статус, схема и домен.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
pub use rustls::RootCertStore;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use serde::Serialize;
use url::Url;
use webpki_roots::TLS_SERVER_ROOTS;

use super::newsletter::validate_https_url;

/// Таймаут всего запроса (подключение, TLS, ожидание ответа, один редирект).
pub const ONE_CLICK_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_HEAD: usize = 8192;

/// Безопасная диагностика редиректа: статус, схема и домен.
/// Путь, query, токены и userinfo сюда никогда не попадают.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RedirectInfo {
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl RedirectInfo {
    fn from_url(status: u16, url: Option<&Url>) -> Self {
        match url {
            Some(url) => Self {
                status,
                scheme: Some(url.scheme().to_ascii_lowercase()),
                host: url.host_str().and_then(safe_host),
            },
            None => Self {
                status,
                scheme: None,
                host: None,
            },
        }
    }
}

/// Оставляет от имени только безопасный домен (без userinfo, пути и query).
fn safe_host(raw: &str) -> Option<String> {
    let host = raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    let valid = host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !host.starts_with('.')
        && !host.contains("..");
    if valid {
        Some(host)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OneClickError {
    #[error("некорректный адрес отписки")]
    InvalidTarget,
    #[error("адрес отписки ведёт на недопустимый сетевой адрес")]
    BlockedAddress,
    #[error("не удалось определить адрес сервера отписки")]
    Resolve,
    #[error("не удалось подключиться к серверу отписки")]
    Connect,
    #[error("сервер отписки не прошёл проверку TLS-сертификата")]
    Tls,
    #[error("ошибка сети при отписке")]
    Io,
    #[error("сервер отписки не ответил вовремя")]
    Timeout,
    #[error("некорректный ответ сервера отписки")]
    Protocol,
    /// Редирект, который нельзя безопасно повторить POST-запросом:
    /// 301/302/303 меняют метод, цепочка длиннее одного шага или другой порт.
    #[error("сервер отписки перенаправляет запрос на неподдерживаемый адрес")]
    Redirected(RedirectInfo),
    /// Редирект на не-HTTPS схему (в том числе понижение HTTPS → HTTP)
    /// или с некорректным/небезопасным адресом.
    #[error("сервер отписки перенаправляет запрос на небезопасный адрес")]
    RedirectedInsecure(RedirectInfo),
    /// Редирект на другой домен: POST туда не отправляется.
    #[error("сервер отписки перенаправляет запрос на другой домен")]
    RedirectedCrossDomain(RedirectInfo),
    #[error("сервер отписки отклонил запрос (HTTP {0})")]
    HttpStatus(u16),
}

impl OneClickError {
    /// Стабильный код для IPC/UI (без URL и деталей запроса).
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidTarget => "invalid_target",
            Self::BlockedAddress => "blocked_address",
            Self::Resolve => "resolve",
            Self::Connect => "connect",
            Self::Tls => "tls",
            Self::Io => "io",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::Redirected(_) => "redirected",
            Self::RedirectedInsecure(_) => "redirect_insecure",
            Self::RedirectedCrossDomain(_) => "redirect_cross_domain",
            Self::HttpStatus(_) => "http_status",
        }
    }

    /// Неопределённый результат: запрос мог уйти, но ответ не получен.
    /// Повторять его автоматически нельзя.
    pub fn is_uncertain(&self) -> bool {
        matches!(self, Self::Io | Self::Timeout | Self::Protocol)
    }

    /// Безопасная диагностика редиректа, если ошибка связана с 3xx.
    pub fn redirect_info(&self) -> Option<RedirectInfo> {
        match self {
            Self::Redirected(info)
            | Self::RedirectedInsecure(info)
            | Self::RedirectedCrossDomain(info) => Some(info.clone()),
            _ => None,
        }
    }
}

/// Проверяет, что IP-адрес является публичным (не служебный/локальный).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let first = octets[0];
    let second = octets[1];
    !(first == 0
        || first == 10
        || (first == 100 && (64..=127).contains(&second))
        || first == 127
        || (first == 169 && second == 254)
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 0 && octets[2] == 0)
        || (first == 192 && second == 0 && octets[2] == 2)
        || (first == 192 && second == 168)
        || (first == 198 && (second == 18 || second == 19))
        || (first == 198 && second == 51 && octets[2] == 100)
        || (first == 203 && second == 0 && octets[2] == 113)
        || first >= 224)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    // IPv4-mapped ::ffff:a.b.c.d — проверяем вложенный IPv4.
    if segments[0] == 0
        && segments[1] == 0
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0xffff
    {
        let v4 = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return is_public_ipv4(v4);
    }
    // Уникальные локальные (fc00::/7) и link-local (fe80::/10).
    if (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    // NAT64 64:ff9b::/96 — проверяем вложенный IPv4.
    if segments[0] == 0x0064
        && segments[1] == 0xff9b
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0
    {
        let v4 = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return is_public_ipv4(v4);
    }
    // Документационный 2001:db8::/32.
    !(segments[0] == 0x2001 && segments[1] == 0x0db8)
}

/// Разобранная цель запроса: хост, порт и путь с query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpsTarget {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Строгая проверка цели One-Click: только https-домен (не IP-литерал), без
/// userinfo, не localhost и не односоставное имя.
pub fn parse_target(raw_url: &str) -> Result<HttpsTarget, OneClickError> {
    let validated = validate_https_url(raw_url).ok_or(OneClickError::InvalidTarget)?;
    let url = Url::parse(&validated).map_err(|_| OneClickError::InvalidTarget)?;
    if url.fragment().is_some() {
        return Err(OneClickError::InvalidTarget);
    }
    let host = url
        .host_str()
        .ok_or(OneClickError::InvalidTarget)?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok()
        || !host.contains('.')
    {
        return Err(OneClickError::InvalidTarget);
    }
    let port = url.port().unwrap_or(443);
    let mut path = url.path().to_string();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    Ok(HttpsTarget { host, port, path })
}

/// Заголовки ответа, нужные клиенту: статус и `Location` для 3xx.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
    pub status: u16,
    pub location: Option<String>,
}

/// Разбирает первую строку HTTP-ответа и возвращает код и остаток заголовков.
fn parse_status_line(head: &str) -> Result<(u16, &str), OneClickError> {
    let (line, rest) = match head.find("\r\n") {
        Some(idx) => (&head[..idx], &head[idx + 2..]),
        None => match head.find('\n') {
            Some(idx) => (&head[..idx], &head[idx + 1..]),
            None => (head, ""),
        },
    };
    let line = line.trim();
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let code_raw = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(OneClickError::Protocol);
    }
    let code: u16 = code_raw.parse().map_err(|_| OneClickError::Protocol)?;
    if !(100..=599).contains(&code) {
        return Err(OneClickError::Protocol);
    }
    Ok((code, rest))
}

/// Достаёт значение заголовка `Location` из блока заголовков (без учёта
/// регистра имени). Значение обрезается по пробелам и не логируется.
pub fn location_header(headers: &str) -> Option<String> {
    for raw_line in headers.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("location") {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Классифицирует полный ответ: 2xx — успех, 3xx — редирект с `Location`,
/// остальное — HTTP-ошибка.
pub fn parse_response_head(head: &str) -> Result<ResponseHead, OneClickError> {
    let (code, rest) = parse_status_line(head)?;
    match code {
        200..=299 => Ok(ResponseHead {
            status: code,
            location: None,
        }),
        300..=399 => Ok(ResponseHead {
            status: code,
            location: location_header(rest),
        }),
        _ => Err(OneClickError::HttpStatus(code)),
    }
}

/// Решает, можно ли повторить One-Click POST по редиректу, и возвращает
/// абсолютный URL назначения (только для внутреннего использования).
///
/// Правила (этап 6.7.1):
/// - `Location` обязателен, без управляющих символов;
/// - схема только `https` (переход на `http` и любые другие схемы запрещены);
/// - без userinfo;
/// - хост и порт совпадают с исходной целью (другой домен — отказ);
/// - статус только 307/308, потому что 301/302/303 меняют POST на GET.
pub fn evaluate_redirect(
    status: u16,
    location: Option<&str>,
    original_url: &str,
    original_host: &str,
    original_port: u16,
) -> Result<String, OneClickError> {
    let location = location.map(str::trim).filter(|v| !v.is_empty());
    let has_controls = location.is_some_and(|v| v.chars().any(|c| c.is_control() || c == ' '));
    if location.is_none() || has_controls {
        return Err(OneClickError::Redirected(RedirectInfo::from_url(
            status, None,
        )));
    }
    let base = match Url::parse(original_url) {
        Ok(url) => url,
        Err(_) => {
            return Err(OneClickError::Redirected(RedirectInfo::from_url(
                status, None,
            )))
        }
    };
    let resolved = match base.join(location.unwrap_or_default()) {
        Ok(url) => url,
        Err(_) => {
            return Err(OneClickError::Redirected(RedirectInfo::from_url(
                status, None,
            )))
        }
    };
    let info = RedirectInfo::from_url(status, Some(&resolved));

    if !resolved.scheme().eq_ignore_ascii_case("https") {
        return Err(OneClickError::RedirectedInsecure(info));
    }
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(OneClickError::RedirectedInsecure(info));
    }
    let Some(host) = resolved.host_str().and_then(safe_host) else {
        return Err(OneClickError::RedirectedInsecure(info));
    };
    if host != original_host.trim_end_matches('.').to_ascii_lowercase() {
        return Err(OneClickError::RedirectedCrossDomain(info));
    }
    let port = resolved.port().unwrap_or(443);
    if port != original_port {
        return Err(OneClickError::Redirected(info));
    }
    if status != 307 && status != 308 {
        return Err(OneClickError::Redirected(info));
    }
    Ok(resolved.to_string())
}

/// Тело запроса RFC 8058: пустое, признак One-Click передаётся заголовком.
fn build_request(target: &HttpsTarget) -> Vec<u8> {
    format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: RustMail\r\nAccept: */*\r\nConnection: close\r\nContent-Length: 0\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\n",
        target.path, target.host
    )
    .into_bytes()
}

fn remaining(deadline: Instant) -> Result<Duration, OneClickError> {
    let now = Instant::now();
    if deadline <= now {
        return Err(OneClickError::Timeout);
    }
    Ok(deadline - now)
}

fn map_io(err: &std::io::Error) -> OneClickError {
    if matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        OneClickError::Timeout
    } else {
        OneClickError::Io
    }
}

fn resolve_public(
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, OneClickError> {
    // Разрешение имени выполняется один раз; все адреса обязаны быть публичными.
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| OneClickError::Resolve)?
        .collect();
    if addrs.is_empty() {
        return Err(OneClickError::Resolve);
    }
    if addrs.iter().any(|addr| !is_public_ip(addr.ip())) {
        return Err(OneClickError::BlockedAddress);
    }
    remaining(deadline)?;
    Ok(addrs)
}

fn tls_config(roots: &RootCertStore) -> Result<ClientConfig, OneClickError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| OneClickError::Tls)?
        .with_root_certificates(roots.clone())
        .with_no_client_auth())
}

fn exchange(
    target: &HttpsTarget,
    addrs: &[SocketAddr],
    roots: &RootCertStore,
    deadline: Instant,
) -> Result<ResponseHead, OneClickError> {
    let mut last_err = OneClickError::Connect;
    let mut tcp: Option<TcpStream> = None;
    for addr in addrs {
        let timeout = remaining(deadline)?;
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => {
                tcp = Some(stream);
                break;
            }
            Err(err) => {
                last_err = if matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    OneClickError::Timeout
                } else {
                    OneClickError::Connect
                };
            }
        }
    }
    let mut tcp = tcp.ok_or(last_err)?;
    let io_timeout = remaining(deadline)?;
    let _ = tcp.set_read_timeout(Some(io_timeout));
    let _ = tcp.set_write_timeout(Some(io_timeout));

    let config = tls_config(roots)?;
    let server_name =
        ServerName::try_from(target.host.clone()).map_err(|_| OneClickError::InvalidTarget)?;
    let mut conn =
        ClientConnection::new(Arc::new(config), server_name).map_err(|_| OneClickError::Tls)?;
    conn.complete_io(&mut tcp).map_err(|err| {
        if matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            OneClickError::Timeout
        } else {
            OneClickError::Tls
        }
    })?;
    let mut stream = StreamOwned::new(conn, tcp);

    let timeout = remaining(deadline)?;
    let _ = stream.sock.set_read_timeout(Some(timeout));
    let _ = stream.sock.set_write_timeout(Some(timeout));

    exchange_stream(&mut stream, &build_request(target), deadline)
}

fn has_header_end(buf: &[u8]) -> bool {
    buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n")
}

/// Один POST. Для 2xx достаточно строки статуса; для 3xx дочитываются
/// заголовки, чтобы получить `Location`. Сам POST здесь не повторяется.
fn exchange_stream<S: Read + Write>(
    stream: &mut S,
    request: &[u8],
    deadline: Instant,
) -> Result<ResponseHead, OneClickError> {
    stream
        .write_all(request)
        .and_then(|_| stream.flush())
        .map_err(|err| map_io(&err))?;

    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    let mut first_line_parsed = false;
    let mut code: u16 = 0;
    loop {
        if head.len() >= MAX_RESPONSE_HEAD {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                head.extend_from_slice(&buf[..n]);
                if !first_line_parsed {
                    let has_line = head.windows(2).any(|w| w == b"\r\n") || head.contains(&b'\n');
                    if has_line {
                        let text = String::from_utf8_lossy(&head);
                        let (parsed, _) = parse_status_line(&text)?;
                        code = parsed;
                        first_line_parsed = true;
                        if (200..=299).contains(&code) {
                            return Ok(ResponseHead {
                                status: code,
                                location: None,
                            });
                        }
                        if !(300..=399).contains(&code) {
                            return Err(OneClickError::HttpStatus(code));
                        }
                    }
                }
                if first_line_parsed && has_header_end(&head) {
                    break;
                }
            }
            Err(err) => return Err(map_io(&err)),
        }
    }
    if !first_line_parsed {
        return Err(if Instant::now() >= deadline {
            OneClickError::Timeout
        } else {
            OneClickError::Protocol
        });
    }
    let text = String::from_utf8_lossy(&head);
    let location = parse_status_line(&text).ok().and_then(|(_, rest)| {
        let end = rest.find("\r\n\r\n").or_else(|| rest.find("\n\n"));
        let headers = match end {
            Some(idx) => &rest[..idx],
            None => rest,
        };
        location_header(headers)
    });
    Ok(ResponseHead {
        status: code,
        location,
    })
}

/// Выполняет RFC 8058 One-Click POST. Синхронный вызов — запускать через
/// `spawn_blocking`. Не повторять при неопределённом результате.
pub fn post_one_click(raw_url: &str, roots: &RootCertStore) -> Result<u16, OneClickError> {
    post_one_click_with_timeout(raw_url, roots, ONE_CLICK_TIMEOUT)
}

pub fn post_one_click_with_timeout(
    raw_url: &str,
    roots: &RootCertStore,
    timeout: Duration,
) -> Result<u16, OneClickError> {
    let deadline = Instant::now() + timeout;
    let target = parse_target(raw_url)?;
    let head = perform_request(&target, roots, deadline)?;
    if (200..=299).contains(&head.status) {
        return Ok(head.status);
    }
    // 3xx: POST уже был выполнен и получил определённый ответ.
    // Следуем не более одного раза и только по правилам evaluate_redirect.
    let next_url = evaluate_redirect(
        head.status,
        head.location.as_deref(),
        raw_url,
        &target.host,
        target.port,
    )?;
    let next = parse_target(&next_url)?;
    let head = perform_request(&next, roots, deadline)?;
    match head.status {
        200..=299 => Ok(head.status),
        300..=399 => Err(OneClickError::Redirected(RedirectInfo::from_url(
            head.status,
            None,
        ))),
        code => Err(OneClickError::HttpStatus(code)),
    }
}

fn perform_request(
    target: &HttpsTarget,
    roots: &RootCertStore,
    deadline: Instant,
) -> Result<ResponseHead, OneClickError> {
    let addrs = resolve_public(&target.host, target.port, deadline)?;
    exchange(target, &addrs, roots, deadline)
}

/// Корневое хранилище webpki — то же, что использует IMAP-клиент.
pub fn default_root_store() -> RootCertStore {
    RootCertStore::from_iter(TLS_SERVER_ROOTS.iter().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err_of(url: &str) -> OneClickError {
        parse_target(url).unwrap_err()
    }

    fn info(status: u16, scheme: Option<&str>, host: Option<&str>) -> RedirectInfo {
        RedirectInfo {
            status,
            scheme: scheme.map(str::to_string),
            host: host.map(str::to_string),
        }
    }

    #[test]
    fn accepts_plain_https_domain() {
        let target = parse_target("https://lists.example.com/unsub?id=1").unwrap();
        assert_eq!(target.host, "lists.example.com");
        assert_eq!(target.port, 443);
        assert_eq!(target.path, "/unsub?id=1");
    }

    #[test]
    fn rejects_http_and_userinfo() {
        assert_eq!(
            err_of("http://lists.example.com/unsub"),
            OneClickError::InvalidTarget
        );
        assert_eq!(
            err_of("https://user:pass@lists.example.com/unsub"),
            OneClickError::InvalidTarget
        );
        assert_eq!(
            err_of("https://user@lists.example.com/unsub"),
            OneClickError::InvalidTarget
        );
    }

    #[test]
    fn rejects_local_and_ip_literals() {
        assert_eq!(
            err_of("https://localhost/unsub"),
            OneClickError::InvalidTarget
        );
        assert_eq!(
            err_of("https://127.0.0.1/unsub"),
            OneClickError::InvalidTarget
        );
        assert_eq!(
            err_of("https://10.0.0.5/unsub"),
            OneClickError::InvalidTarget
        );
        assert_eq!(err_of("https://[::1]/unsub"), OneClickError::InvalidTarget);
        assert_eq!(
            err_of("https://intranet/unsub"),
            OneClickError::InvalidTarget
        );
    }

    #[test]
    fn private_and_link_local_ips_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} must be blocked");
        }
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} must be allowed");
        }
    }

    #[test]
    fn response_head_is_classified() {
        assert_eq!(
            parse_response_head("HTTP/1.1 200 OK\r\n\r\n"),
            Ok(ResponseHead {
                status: 200,
                location: None
            })
        );
        assert_eq!(
            parse_response_head("HTTP/1.1 302 Found\r\nLocation: https://evil.example/\r\n\r\n"),
            Ok(ResponseHead {
                status: 302,
                location: Some("https://evil.example/".into())
            })
        );
        assert_eq!(
            parse_response_head("HTTP/1.1 301 Moved Permanently\r\n\r\n"),
            Ok(ResponseHead {
                status: 301,
                location: None
            })
        );
        assert_eq!(
            parse_response_head("HTTP/2 200\r\n"),
            Ok(ResponseHead {
                status: 200,
                location: None
            })
        );
        assert_eq!(
            parse_response_head("HTTP/1.1 404 Not Found\r\n\r\n"),
            Err(OneClickError::HttpStatus(404))
        );
        assert_eq!(parse_response_head("garbage"), Err(OneClickError::Protocol));
    }

    #[test]
    fn location_header_is_case_insensitive() {
        let head = "HTTP/1.1 307 Temporary Redirect\r\nDate: now\r\nlocation: /next?t=1\r\n\r\n";
        let response = parse_response_head(head).unwrap();
        assert_eq!(response.status, 307);
        assert_eq!(response.location.as_deref(), Some("/next?t=1"));
    }

    #[test]
    fn same_host_https_307_redirect_is_followable() {
        let url = "https://lists.example.com/unsub?token=SECRET";
        let next = evaluate_redirect(
            307,
            Some("/unsub-confirm?token=SECRET"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap();
        assert_eq!(next, "https://lists.example.com/unsub-confirm?token=SECRET");
        let next308 = evaluate_redirect(
            308,
            Some("https://lists.example.com/confirm"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap();
        assert_eq!(next308, "https://lists.example.com/confirm");
    }

    #[test]
    fn http_redirect_is_rejected_as_insecure() {
        let url = "https://lists.example.com/unsub?token=SECRET";
        let err = evaluate_redirect(
            307,
            Some("http://lists.example.com/unsub"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap_err();
        assert_eq!(err.code(), "redirect_insecure");
        let info = err.redirect_info().unwrap();
        assert_eq!(info.status, 307);
        assert_eq!(info.scheme.as_deref(), Some("http"));
        assert_eq!(info.host.as_deref(), Some("lists.example.com"));
    }

    #[test]
    fn cross_domain_redirect_is_never_followed() {
        let url = "https://lists.example.com/unsub?token=SECRET";
        for status in [307, 308] {
            let err = evaluate_redirect(
                status,
                Some("https://other.example.net/unsub?token=SECRET"),
                url,
                "lists.example.com",
                443,
            )
            .unwrap_err();
            assert_eq!(err.code(), "redirect_cross_domain");
            let info = err.redirect_info().unwrap();
            assert_eq!(info.scheme.as_deref(), Some("https"));
            assert_eq!(info.host.as_deref(), Some("other.example.net"));
        }
    }

    #[test]
    fn redirect_to_other_port_or_with_userinfo_is_rejected() {
        let url = "https://lists.example.com/unsub";
        let other_port = evaluate_redirect(
            307,
            Some("https://lists.example.com:8443/x"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap_err();
        assert_eq!(other_port.code(), "redirected");
        let userinfo = evaluate_redirect(
            307,
            Some("https://user:pass@lists.example.com/x"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap_err();
        assert_eq!(userinfo.code(), "redirect_insecure");
    }

    #[test]
    fn method_changing_redirects_are_not_followed() {
        let url = "https://lists.example.com/unsub";
        for status in [301, 302, 303] {
            let err = evaluate_redirect(
                status,
                Some("https://lists.example.com/next"),
                url,
                "lists.example.com",
                443,
            )
            .unwrap_err();
            assert_eq!(err.code(), "redirected");
            assert_eq!(err.redirect_info().unwrap().status, status);
        }
        let no_location = evaluate_redirect(307, None, url, "lists.example.com", 443).unwrap_err();
        assert_eq!(no_location.code(), "redirected");
        let bad_scheme = evaluate_redirect(
            307,
            Some("javascript:alert(1)"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap_err();
        assert_eq!(bad_scheme.code(), "redirect_insecure");
    }

    #[test]
    fn redirect_diagnostics_never_expose_path_or_token() {
        let url = "https://lists.example.com/unsub?token=SECRET123";
        let err = evaluate_redirect(
            302,
            Some("http://lists.example.com/next?token=SECRET123"),
            url,
            "lists.example.com",
            443,
        )
        .unwrap_err();
        let info = err.redirect_info().unwrap();
        let serialized = serde_json::to_string(&info).unwrap();
        assert!(!serialized.contains("SECRET123"));
        assert!(!serialized.contains("/next"));
        assert!(!err.to_string().contains("SECRET123"));
        assert!(!err.to_string().contains("lists.example.com"));
    }

    #[test]
    fn request_has_rfc8058_header_and_no_cookies_or_auth() {
        let target = parse_target("https://lists.example.com/unsub?t=secret").unwrap();
        let request = String::from_utf8(build_request(&target)).unwrap();
        assert!(request.starts_with("POST /unsub?t=secret HTTP/1.1\r\n"));
        assert!(request.contains("Host: lists.example.com\r\n"));
        assert!(request.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n"));
        assert!(request.contains("Content-Length: 0\r\n"));
        assert!(!request.to_ascii_lowercase().contains("cookie"));
        assert!(!request.to_ascii_lowercase().contains("authorization"));
        assert!(request.ends_with("\r\n\r\n"));
    }

    #[test]
    fn errors_do_not_leak_url_or_token() {
        let secret = "https://user@lists.example.com/unsub?token=SECRET123";
        let err = parse_target(secret).unwrap_err();
        assert!(!err.to_string().contains("SECRET123"));
        assert!(!err.code().contains("SECRET123"));
        let blocked = parse_target("https://localhost/unsub?token=SECRET123").unwrap_err();
        assert!(!blocked.to_string().contains("SECRET123"));
    }

    #[test]
    fn uncertain_errors_are_flagged() {
        assert!(OneClickError::Timeout.is_uncertain());
        assert!(OneClickError::Io.is_uncertain());
        assert!(OneClickError::Protocol.is_uncertain());
        assert!(!OneClickError::Redirected(info(302, None, None)).is_uncertain());
        assert!(!OneClickError::RedirectedInsecure(info(307, Some("http"), None)).is_uncertain());
        assert!(
            !OneClickError::RedirectedCrossDomain(info(307, Some("https"), None)).is_uncertain()
        );
        assert!(!OneClickError::HttpStatus(400).is_uncertain());
        assert!(!OneClickError::BlockedAddress.is_uncertain());
    }

    #[test]
    fn unreachable_external_connection_returns_network_error() {
        // Детерминированно проверяем только отказ до сети: разрешение имени
        // или локальный адрес не должны приводить к реальному TCP-соединению.
        let roots = default_root_store();
        let err = post_one_click_with_timeout(
            "https://127.0.0.1/unsub",
            &roots,
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert_eq!(err, OneClickError::InvalidTarget);
    }

    /// Поток-заглушка: отдаёт заранее заданный ответ и считает записи.
    struct FakeStream {
        response: &'static [u8],
        writes: usize,
        read_done: bool,
    }

    impl Read for FakeStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.read_done {
                return Ok(0);
            }
            self.read_done = true;
            let n = self.response.len().min(buf.len());
            buf[..n].copy_from_slice(&self.response[..n]);
            Ok(n)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn redirect_response_reads_location_and_post_sent_only_once() {
        let mut stream = FakeStream {
            response: b"HTTP/1.1 302 Found\r\nLocation: https://example.com/unsub\r\n\r\n",
            writes: 0,
            read_done: false,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = exchange_stream(&mut stream, b"POST /unsub HTTP/1.1\r\n\r\n", deadline);
        assert_eq!(
            result,
            Ok(ResponseHead {
                status: 302,
                location: Some("https://example.com/unsub".into())
            })
        );
        assert_eq!(stream.writes, 1, "POST must be written exactly once");
    }

    #[test]
    fn ok_response_is_sent_once_and_reported_as_success() {
        let mut stream = FakeStream {
            response: b"HTTP/1.1 200 OK\r\n",
            writes: 0,
            read_done: false,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = exchange_stream(&mut stream, b"POST /unsub HTTP/1.1\r\n\r\n", deadline);
        assert_eq!(
            result,
            Ok(ResponseHead {
                status: 200,
                location: None
            })
        );
        assert_eq!(stream.writes, 1);
    }
}

// ---------------------------------------------------------------------------
// OAuth 2.0 token endpoint: POST application/x-www-form-urlencoded (RFC 6749 §4.1.3).
//
// Тот же TLS-стек rustls + webpki-roots и те же проверки цели (только https,
// публичные IP, без userinfo), что у One-Click. Отличия политики:
// - тело запроса — форма, ответ читается целиком (до `FORM_RESPONSE_LIMIT`);
// - 3xx не преследуются: token endpoint не должен перенаправлять запрос
//   с authorization code / refresh token (любой 3xx — ошибка);
// - токены, тело формы и URL не попадают в ошибки и логи.
// ---------------------------------------------------------------------------

/// Максимальный размер ответа token endpoint (заголовки отдельно).
pub const FORM_RESPONSE_LIMIT: usize = 64 * 1024;
/// Таймаут запроса к token endpoint по умолчанию.
pub const FORM_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPostResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormPostError {
    #[error("некорректный адрес token endpoint")]
    InvalidTarget,
    #[error("адрес token endpoint не является публичным")]
    BlockedAddress,
    #[error("не удалось разрешить адрес token endpoint")]
    Resolve,
    #[error("не удалось подключиться к token endpoint")]
    Connect,
    #[error("ошибка TLS при обращении к token endpoint")]
    Tls,
    #[error("сетевая ошибка при обращении к token endpoint")]
    Io,
    #[error("таймаут обращения к token endpoint")]
    Timeout,
    #[error("некорректный HTTP-ответ token endpoint")]
    Protocol,
    #[error("token endpoint вернул редирект (HTTP {0}) — редиректы запрещены")]
    Redirect(u16),
    #[error("ответ token endpoint превышает допустимый размер")]
    ResponseTooLarge,
}

impl FormPostError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidTarget => "invalid_target",
            Self::BlockedAddress => "blocked_address",
            Self::Resolve => "resolve",
            Self::Connect => "connect",
            Self::Tls => "tls",
            Self::Io => "io",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::Redirect(_) => "redirect",
            Self::ResponseTooLarge => "response_too_large",
        }
    }
}

fn build_form_request(target: &HttpsTarget, body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: RustMail\r\nAccept: application/json\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        target.path,
        target.host,
        body.len()
    )
    .into_bytes();
    head.extend_from_slice(body);
    head
}

/// Проверка цели token endpoint: только https-домен (не localhost/IP), порт 443
/// или явный, без userinfo. Переиспользует правила `parse_target`.
pub fn parse_form_target(raw_url: &str) -> Result<HttpsTarget, FormPostError> {
    parse_target(raw_url).map_err(|err| match err {
        OneClickError::BlockedAddress => FormPostError::BlockedAddress,
        OneClickError::InvalidTarget => FormPostError::InvalidTarget,
        _ => FormPostError::InvalidTarget,
    })
}

fn header_value(headers: &str, name: &str) -> Option<String> {
    for raw_line in headers.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(name) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// Максимальный размер ответа Gmail REST API (тело письма в base64url).
pub const GMAIL_RESPONSE_LIMIT: usize = 32 * 1024 * 1024;

/// Читает полный HTTP-ответ (заголовки + тело) с лимитом и без редиректов.
#[cfg(test)]
fn exchange_form_stream<S: Read + Write>(
    stream: &mut S,
    request: &[u8],
    deadline: Instant,
) -> Result<FormPostResponse, FormPostError> {
    exchange_form_stream_with_limit(stream, request, deadline, FORM_RESPONSE_LIMIT)
}

fn exchange_form_stream_with_limit<S: Read + Write>(
    stream: &mut S,
    request: &[u8],
    deadline: Instant,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    stream
        .write_all(request)
        .and_then(|_| stream.flush())
        .map_err(|err| match map_io(&err) {
            OneClickError::Timeout => FormPostError::Timeout,
            _ => FormPostError::Io,
        })?;
    tracing::debug!(
        stage = "http_request_sent",
        http_request_sent = true,
        "HTTPS-запрос отправлен"
    );

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut status: u16 = 0;
    let mut content_type: Option<String> = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                return Err(match map_io(&err) {
                    OneClickError::Timeout => FormPostError::Timeout,
                    _ => FormPostError::Io,
                })
            }
        };
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > limit + 16 * 1024 {
            return Err(FormPostError::ResponseTooLarge);
        }
        if header_end.is_none() {
            if let Some(idx) = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|idx| idx + 4)
                .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|idx| idx + 2))
            {
                let head_text = String::from_utf8_lossy(&raw[..idx]).to_string();
                let (code, rest) =
                    parse_status_line(&head_text).map_err(|_| FormPostError::Protocol)?;
                tracing::debug!(
                    stage = "http_status",
                    http_status = code,
                    "получен HTTP-статус"
                );
                if (300..=399).contains(&code) {
                    return Err(FormPostError::Redirect(code));
                }
                if !(200..=299).contains(&code) && !(400..=599).contains(&code) {
                    return Err(FormPostError::Protocol);
                }
                let headers_block = match rest.find("\r\n\r\n") {
                    Some(pos) => &rest[..pos],
                    None => rest,
                };
                if let Some(value) = header_value(headers_block, "content-length") {
                    content_length = value.parse::<usize>().ok();
                    if content_length.is_some_and(|len| len > limit) {
                        return Err(FormPostError::ResponseTooLarge);
                    }
                }
                chunked = header_value(headers_block, "transfer-encoding")
                    .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
                content_type = header_value(headers_block, "content-type")
                    .map(|value| value.trim().to_string());
                status = code;
                header_end = Some(idx);
            }
        }
        if let Some(start) = header_end {
            let body_len = raw.len() - start;
            if !chunked {
                if let Some(len) = content_length {
                    if body_len >= len {
                        break;
                    }
                }
            } else if raw[start..].windows(5).any(|w| w == b"0\r\n\r\n") {
                break;
            }
        }
    }

    let start = header_end.ok_or(if Instant::now() >= deadline {
        FormPostError::Timeout
    } else {
        FormPostError::Protocol
    })?;
    let body_raw = &raw[start..];
    let body_owned;
    let body: &[u8] = if chunked {
        body_owned = decode_chunked_with_limit(body_raw, limit)?;
        &body_owned
    } else if let Some(len) = content_length {
        if body_raw.len() < len {
            return Err(FormPostError::Protocol);
        }
        &body_raw[..len]
    } else {
        strip_chunked_tail(body_raw)
    };
    if body.len() > limit {
        return Err(FormPostError::ResponseTooLarge);
    }
    Ok(FormPostResponse {
        status,
        content_type,
        body: body.to_vec(),
    })
}

fn strip_chunked_tail(body: &[u8]) -> &[u8] {
    body
}

fn decode_chunked_with_limit(mut raw: &[u8], limit: usize) -> Result<Vec<u8>, FormPostError> {
    let mut out = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or(FormPostError::Protocol)?;
        let line = std::str::from_utf8(&raw[..line_end]).map_err(|_| FormPostError::Protocol)?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| FormPostError::Protocol)?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            break;
        }
        if raw.len() < size + 2 {
            return Err(FormPostError::Protocol);
        }
        if out.len() + size > limit {
            return Err(FormPostError::ResponseTooLarge);
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
    Ok(out)
}

fn exchange_form(
    target: &HttpsTarget,
    addrs: &[SocketAddr],
    roots: &RootCertStore,
    request: &[u8],
    deadline: Instant,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    let mut last_err = FormPostError::Connect;
    let mut tcp: Option<TcpStream> = None;
    for addr in addrs {
        let timeout = remaining(deadline).map_err(|_| FormPostError::Timeout)?;
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => {
                tcp = Some(stream);
                break;
            }
            Err(err) => {
                last_err = if matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    FormPostError::Timeout
                } else {
                    FormPostError::Connect
                };
            }
        }
    }
    let mut tcp = tcp.ok_or(last_err)?;
    let io_timeout = remaining(deadline).map_err(|_| FormPostError::Timeout)?;
    let _ = tcp.set_read_timeout(Some(io_timeout));
    let _ = tcp.set_write_timeout(Some(io_timeout));

    let config = tls_config(roots).map_err(|_| FormPostError::Tls)?;
    let server_name =
        ServerName::try_from(target.host.clone()).map_err(|_| FormPostError::InvalidTarget)?;
    let mut conn =
        ClientConnection::new(Arc::new(config), server_name).map_err(|_| FormPostError::Tls)?;
    conn.complete_io(&mut tcp).map_err(|err| {
        if matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            FormPostError::Timeout
        } else {
            FormPostError::Tls
        }
    })?;
    let mut stream = StreamOwned::new(conn, tcp);
    let timeout = remaining(deadline).map_err(|_| FormPostError::Timeout)?;
    let _ = stream.sock.set_read_timeout(Some(timeout));
    let _ = stream.sock.set_write_timeout(Some(timeout));
    exchange_form_stream_with_limit(&mut stream, request, deadline, limit)
}

/// POST формы на token endpoint. Синхронный вызов — запускать через
/// `spawn_blocking`. 3xx — ошибка `Redirect`, без повторной отправки.
pub fn post_form_with_timeout(
    raw_url: &str,
    body: &str,
    roots: &RootCertStore,
    timeout: Duration,
) -> Result<FormPostResponse, FormPostError> {
    let deadline = Instant::now() + timeout;
    let target = parse_form_target(raw_url)?;
    let addrs = resolve_public(&target.host, target.port, deadline).map_err(|err| match err {
        OneClickError::BlockedAddress => FormPostError::BlockedAddress,
        OneClickError::Resolve => FormPostError::Resolve,
        OneClickError::Timeout => FormPostError::Timeout,
        OneClickError::InvalidTarget => FormPostError::InvalidTarget,
        _ => FormPostError::Connect,
    })?;
    let request = build_form_request(&target, body.as_bytes());
    exchange_form(
        &target,
        &addrs,
        roots,
        &request,
        deadline,
        FORM_RESPONSE_LIMIT,
    )
}

pub fn post_form(
    raw_url: &str,
    body: &str,
    roots: &RootCertStore,
) -> Result<FormPostResponse, FormPostError> {
    post_form_with_timeout(raw_url, body, roots, FORM_TIMEOUT)
}

/// GET JSON с `Authorization: Bearer` (профиль OIDC userinfo). Тот же транспорт
/// и та же политика цели, что у token endpoint; токен не логируется и не попадает
/// в текст ошибок.
pub fn get_json_with_bearer(
    raw_url: &str,
    bearer: &str,
    roots: &RootCertStore,
    timeout: Duration,
) -> Result<FormPostResponse, FormPostError> {
    get_json_with_bearer_limit(raw_url, bearer, roots, timeout, FORM_RESPONSE_LIMIT)
}

/// GET JSON с `Authorization: Bearer` и явным лимитом размера ответа (Gmail API).
pub fn get_json_with_bearer_limit(
    raw_url: &str,
    bearer: &str,
    roots: &RootCertStore,
    timeout: Duration,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    if bearer.is_empty() || bearer.chars().any(|c| c.is_control() || c == ' ') {
        return Err(FormPostError::InvalidTarget);
    }
    let deadline = Instant::now() + timeout;
    let target = parse_form_target(raw_url)?;
    let addrs = resolve_public(&target.host, target.port, deadline).map_err(|err| match err {
        OneClickError::BlockedAddress => FormPostError::BlockedAddress,
        OneClickError::Resolve => FormPostError::Resolve,
        OneClickError::Timeout => FormPostError::Timeout,
        OneClickError::InvalidTarget => FormPostError::InvalidTarget,
        _ => FormPostError::Connect,
    })?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: RustMail\r\nAccept: application/json\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        target.path, target.host, bearer
    )
    .into_bytes();
    exchange_form(&target, &addrs, roots, &request, deadline, limit)
}

/// JSON POST с `Authorization: Bearer` (Gmail API: отправка и черновики).
pub fn post_json_with_bearer_limit(
    raw_url: &str,
    bearer: &str,
    body: &[u8],
    roots: &RootCertStore,
    timeout: Duration,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    send_json_with_bearer("POST", raw_url, bearer, Some(body), roots, timeout, limit)
}

/// JSON PUT с `Authorization: Bearer` (Gmail API: обновление черновика).
pub fn put_json_with_bearer_limit(
    raw_url: &str,
    bearer: &str,
    body: &[u8],
    roots: &RootCertStore,
    timeout: Duration,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    send_json_with_bearer("PUT", raw_url, bearer, Some(body), roots, timeout, limit)
}

/// DELETE с `Authorization: Bearer` (Gmail API: удаление черновика).
pub fn delete_with_bearer_limit(
    raw_url: &str,
    bearer: &str,
    roots: &RootCertStore,
    timeout: Duration,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    send_json_with_bearer("DELETE", raw_url, bearer, None, roots, timeout, limit)
}

fn send_json_with_bearer(
    method: &str,
    raw_url: &str,
    bearer: &str,
    body: Option<&[u8]>,
    roots: &RootCertStore,
    timeout: Duration,
    limit: usize,
) -> Result<FormPostResponse, FormPostError> {
    if bearer.is_empty() || bearer.chars().any(|c| c.is_control() || c == ' ') {
        return Err(FormPostError::InvalidTarget);
    }
    let deadline = Instant::now() + timeout;
    let target = parse_form_target(raw_url)?;
    let addrs = resolve_public(&target.host, target.port, deadline).map_err(|err| match err {
        OneClickError::BlockedAddress => FormPostError::BlockedAddress,
        OneClickError::Resolve => FormPostError::Resolve,
        OneClickError::Timeout => FormPostError::Timeout,
        OneClickError::InvalidTarget => FormPostError::InvalidTarget,
        _ => FormPostError::Connect,
    })?;
    let mut request = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: RustMail\r\nAccept: application/json\r\nAuthorization: Bearer {bearer}\r\n",
        target.path, target.host
    );
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("Connection: close\r\n\r\n");
    let mut bytes = request.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    exchange_form(&target, &addrs, roots, &bytes, deadline, limit)
}

#[cfg(test)]
mod oauth_transport_tests {
    use super::*;

    struct MockStream {
        response: Vec<u8>,
        pos: usize,
        written: Vec<u8>,
    }

    impl MockStream {
        fn new(response: impl Into<Vec<u8>>) -> Self {
            Self {
                response: response.into(),
                pos: 0,
                written: Vec::new(),
            }
        }
    }

    impl Read for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let remaining = &self.response[self.pos..];
            let n = remaining.len().min(buf.len());
            buf[..n].copy_from_slice(&remaining[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Write for MockStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn form_request() -> Vec<u8> {
        b"POST /token HTTP/1.1\r\nHost: oauth2.googleapis.com\r\n\r\n".to_vec()
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn form_response_returns_status_and_body() {
        let mut stream = MockStream::new(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}".to_vec(),
        );
        let reply = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, b"{\"ok\":true}");
        assert!(stream.written.starts_with(b"POST /token HTTP/1.1\r\n"));
    }

    #[test]
    fn oauth_error_status_is_returned_to_the_library() {
        let body = br#"{"error":"invalid_grant"}"#;
        let mut response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let mut stream = MockStream::new(response);
        let reply = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap();
        assert_eq!(reply.status, 400);
        assert_eq!(reply.body, body);
    }

    #[test]
    fn redirects_are_rejected_and_never_followed() {
        for code in [301u16, 302, 303, 307, 308] {
            let response = format!(
                "HTTP/1.1 {code} Redirect\r\nLocation: https://evil.example/token\r\nContent-Length: 0\r\n\r\n"
            );
            let mut stream = MockStream::new(response.into_bytes());
            let err = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap_err();
            assert_eq!(err, FormPostError::Redirect(code), "код {code}");
            assert_eq!(
                stream.written,
                form_request(),
                "повторный запрос не отправлен"
            );
        }
    }

    #[test]
    fn oversized_content_length_is_rejected() {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            FORM_RESPONSE_LIMIT + 1
        );
        let mut stream = MockStream::new(response.into_bytes());
        let err = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap_err();
        assert_eq!(err, FormPostError::ResponseTooLarge);
    }

    #[test]
    fn oversized_body_without_content_length_is_rejected() {
        let mut response = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        response.extend(vec![b'a'; FORM_RESPONSE_LIMIT + 17 * 1024]);
        let mut stream = MockStream::new(response);
        let err = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap_err();
        assert_eq!(err, FormPostError::ResponseTooLarge);
    }

    #[test]
    fn chunked_response_is_decoded_with_limit() {
        let mut response =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
                .to_vec();
        let mut stream = MockStream::new(response.clone());
        let reply = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap();
        assert_eq!(reply.body, b"hello world");

        response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        let big = format!("{:x}\r\n", FORM_RESPONSE_LIMIT + 1);
        response.extend_from_slice(big.as_bytes());
        response.extend(vec![b'b'; FORM_RESPONSE_LIMIT + 1]);
        response.extend_from_slice(b"\r\n0\r\n\r\n");
        let mut stream = MockStream::new(response);
        let err = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap_err();
        assert_eq!(err, FormPostError::ResponseTooLarge);
    }

    #[test]
    fn invalid_status_line_is_protocol_error() {
        let mut stream = MockStream::new(b"NOT HTTP\r\n\r\n".to_vec());
        let err = exchange_form_stream(&mut stream, &form_request(), deadline()).unwrap_err();
        assert_eq!(err, FormPostError::Protocol);
    }

    #[test]
    fn form_target_requires_https_public_host() {
        let target = parse_form_target("https://oauth2.googleapis.com/token").unwrap();
        assert_eq!(target.host, "oauth2.googleapis.com");
        assert_eq!(target.path, "/token");

        for bad in [
            "http://oauth2.googleapis.com/token",
            "https://localhost/token",
            "https://127.0.0.1/token",
            "https://user:pass@oauth2.googleapis.com/token",
            "https://oauth2.googleapis.com/token#frag",
        ] {
            assert!(
                parse_form_target(bad).is_err(),
                "должен быть отклонён: {bad}"
            );
        }
    }

    #[test]
    fn form_request_carries_urlencoded_body() {
        let target = parse_form_target("https://oauth2.googleapis.com/token").unwrap();
        let request = build_form_request(&target, b"grant_type=authorization_code");
        let text = String::from_utf8(request).unwrap();
        assert!(text.starts_with("POST /token HTTP/1.1\r\n"));
        assert!(text.contains("Host: oauth2.googleapis.com\r\n"));
        assert!(text.contains("Content-Type: application/x-www-form-urlencoded\r\n"));
        assert!(text.contains(&format!(
            "Content-Length: {}\r\n",
            "grant_type=authorization_code".len()
        )));
        assert!(text.ends_with("\r\n\r\ngrant_type=authorization_code"));
    }
}
