//! Загрузка внешних изображений по явному запросу пользователя.
//!
//! Всегда вызывается только после нажатия «Загрузить изображения»; при
//! разборе MIME внешние картинки заменены инертными маркерами
//! (`BLOCKED_IMAGE_PREFIX`) и не запрашиваются. Здесь маркеры декодируются,
//! URL проверяются (только http/https, только публичные адреса — защита от
//! SSRF), редиректы проверяются на каждом шаге, размеры и количество
//! ограничены. HTTP/HTTPS реализованы на уже имеющихся rustls/webpki-roots
//! без новых зависимостей.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use url::Url;

use crate::adapters::mime::{decode_blocked_image_url, BLOCKED_IMAGE_PREFIX};
use crate::error::{CoreError, CoreResult};

pub const MAX_IMAGES_PER_MESSAGE: usize = 20;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 3;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteImagesResult {
    pub fragment: String,
    pub loaded: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Проверяет URL изображения: только http/https, без учётных данных и без
/// приватных/служебных адресов в IP-литерале.
pub fn validate_remote_image_url(raw: &str) -> CoreResult<Url> {
    let url = Url::parse(raw.trim())
        .map_err(|_| CoreError::Invalid("некорректный URL изображения".into()))?;
    validate_parsed_url(&url)?;
    Ok(url)
}

fn validate_parsed_url(url: &Url) -> CoreResult<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::Invalid(
            "разрешены только http и https для изображений".into(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CoreError::Invalid("URL с учётными данными запрещён".into()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| CoreError::Invalid("в URL нет хоста".into()))?;
    let host_lower = host.to_ascii_lowercase();
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(CoreError::Invalid(
                "запрещённый адрес изображения (локальная или внутренняя сеть)".into(),
            ));
        }
        return Ok(());
    }
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || host_lower.ends_with(".localdomain")
        || !host_lower.contains('.')
    {
        return Err(CoreError::Invalid("запрещённый хост изображения".into()));
    }
    Ok(())
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_v4(mapped);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || (v6.segments()[0] & 0xffc0) == 0xfec0
                || v6 == Ipv6Addr::LOCALHOST
        }
    }
}

fn is_forbidden_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] & 0xfe) == 18)
        || o[0] >= 240
}

/// Загружает внешние изображения, закодированные в `html` маркерами
/// `BLOCKED_IMAGE_PREFIX`, и подставляет их как `data:`-URI. Ошибки отдельных
/// картинок не отменяют остальные: не загруженные остаются заблокированными.
pub async fn load_remote_images(html: &str, max_images: usize) -> CoreResult<RemoteImagesResult> {
    let html_owned = html.to_string();
    let limit = max_images.min(MAX_IMAGES_PER_MESSAGE);
    let result =
        tokio::task::spawn_blocking(move || load_remote_images_blocking(&html_owned, limit))
            .await
            .map_err(|_| {
                CoreError::Connection("внутренняя ошибка загрузки изображений".into())
            })??;
    Ok(result)
}

fn load_remote_images_blocking(html: &str, max_images: usize) -> CoreResult<RemoteImagesResult> {
    let mut urls: Vec<String> = Vec::new();
    let mut failed = 0usize;
    let mut errors = Vec::new();
    let marker = "src=";
    let lower = html.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find(marker) {
        let pos = search + rel + marker.len();
        let bytes = html.as_bytes();
        let Some(&quote) = bytes.get(pos) else { break };
        if quote != b'"' && quote != b'\'' {
            search = pos;
            continue;
        }
        let start = pos + 1;
        let Some(end_rel) = html[start..].find(quote as char) else {
            break;
        };
        let value = &html[start..start + end_rel];
        if value.starts_with(BLOCKED_IMAGE_PREFIX) {
            if let Some(url) = decode_blocked_image_url(value) {
                if !urls.contains(&url) {
                    urls.push(url);
                }
            }
        }
        search = start + end_rel + 1;
    }

    let mut loaded_map: Vec<(String, String)> = Vec::new();
    let mut loaded = 0usize;
    for url in urls {
        if loaded >= max_images {
            failed += 1;
            errors.push("превышен лимит количества изображений в письме".into());
            continue;
        }
        match fetch_image(&url) {
            Ok(data_uri) => {
                loaded += 1;
                loaded_map.push((url, data_uri));
            }
            Err(err) => {
                failed += 1;
                errors.push(format!("{url}: {err}"));
            }
        }
    }

    Ok(RemoteImagesResult {
        fragment: substitute_loaded_images(html, &loaded_map),
        loaded,
        failed,
        errors,
    })
}

/// Заменяет маркеры `BLOCKED_IMAGE_PREFIX` на полученные `data:`-URI.
/// Неудачно загруженные картинки остаются инертными маркерами.
fn substitute_loaded_images(html: &str, loaded_map: &[(String, String)]) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut last = 0usize;
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find("src=") {
        let pos = search + rel + 4;
        let bytes = html.as_bytes();
        let Some(&quote) = bytes.get(pos) else { break };
        if quote != b'"' && quote != b'\'' {
            search = pos;
            continue;
        }
        let start = pos + 1;
        let Some(end_rel) = html[start..].find(quote as char) else {
            break;
        };
        let end = start + end_rel;
        let value = &html[start..end];
        if value.starts_with(BLOCKED_IMAGE_PREFIX) {
            if let Some(url) = decode_blocked_image_url(value) {
                if let Some((_, data_uri)) = loaded_map.iter().find(|(u, _)| u == &url) {
                    out.push_str(&html[last..start]);
                    out.push_str(data_uri);
                    last = end;
                }
            }
        }
        search = end + 1;
    }
    out.push_str(&html[last..]);
    out
}

fn fetch_image(raw_url: &str) -> CoreResult<String> {
    let mut url = validate_remote_image_url(raw_url)?;
    for _ in 0..=MAX_REDIRECTS {
        let response = fetch_once(&url)?;
        match response {
            HttpOutcome::Redirect(location) => {
                let next = url
                    .join(&location)
                    .map_err(|_| CoreError::Invalid("некорректный адрес перенаправления".into()))?;
                validate_parsed_url(&next)?;
                url = next;
            }
            HttpOutcome::Image { mime, body } => {
                if body.len() > MAX_IMAGE_BYTES {
                    return Err(CoreError::Invalid("изображение слишком большое".into()));
                }
                let encoded = base64_encode(&body);
                return Ok(format!("data:{mime};base64,{encoded}"));
            }
        }
    }
    Err(CoreError::Invalid("слишком много перенаправлений".into()))
}

enum HttpOutcome {
    Redirect(String),
    Image { mime: String, body: Vec<u8> },
}

fn resolve_public_addrs(url: &Url) -> CoreResult<Vec<SocketAddr>> {
    let host = url
        .host_str()
        .ok_or_else(|| CoreError::Invalid("в URL нет хоста".into()))?;
    let port = url.port_or_known_default().unwrap_or(80);
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| CoreError::Connection("не удалось разрешить адрес изображения".into()))?
        .collect();
    if addrs.is_empty() {
        return Err(CoreError::Connection(
            "не удалось разрешить адрес изображения".into(),
        ));
    }
    if addrs.iter().any(|a| is_forbidden_ip(a.ip())) {
        return Err(CoreError::Invalid(
            "адрес изображения указывает на локальную или внутреннюю сеть".into(),
        ));
    }
    Ok(addrs)
}

fn fetch_once(url: &Url) -> CoreResult<HttpOutcome> {
    validate_parsed_url(url)?;
    let addrs = resolve_public_addrs(url)?;
    let addr = addrs[0];
    let tcp = TcpStream::connect_timeout(&addr, IO_TIMEOUT).map_err(|_| {
        CoreError::Connection("не удалось подключиться к серверу изображений".into())
    })?;
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
    let host = url.host_str().unwrap_or("").to_string();
    let host_header = if url.port().is_some() {
        format!("{host}:{}", url.port().unwrap_or(0))
    } else {
        host.clone()
    };
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    let request = format!(
        "GET {path}{} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: RustMail/0.1\r\nAccept: image/png,image/jpeg,image/gif,image/webp,image/*;q=0.5\r\nConnection: close\r\n\r\n",
        url.query().map(|q| format!("?{q}")).unwrap_or_default()
    );

    let is_https = url.scheme() == "https";
    let response = if is_https {
        let mut store = RootCertStore::empty();
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| CoreError::Tls("TLS недоступен".into()))?
            .with_root_certificates(store)
            .with_no_client_auth();
        let server_name = ServerName::try_from(host.clone())
            .map_err(|_| CoreError::Invalid("некорректное имя сервера".into()))?;
        let conn = ClientConnection::new(Arc::new(config), server_name)
            .map_err(|_| CoreError::Tls("не удалось начать TLS-сессию".into()))?;
        let mut stream = StreamOwned::new(conn, tcp);
        stream
            .write_all(request.as_bytes())
            .map_err(|_| CoreError::Connection("ошибка отправки запроса".into()))?;
        read_http_response(&mut stream)?
    } else {
        let mut stream = tcp;
        stream
            .write_all(request.as_bytes())
            .map_err(|_| CoreError::Connection("ошибка отправки запроса".into()))?;
        read_http_response(&mut stream)?
    };
    parse_http_response(response)
}

fn read_http_response<S: Read>(stream: &mut S) -> CoreResult<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    // Заголовки читаем до разделителя, тело — не больше MAX_IMAGE_BYTES + запас.
    let limit = MAX_HEADER_BYTES + MAX_IMAGE_BYTES + 1024;
    loop {
        let n = stream
            .read(&mut chunk)
            .map_err(|_| CoreError::Connection("ошибка чтения изображения".into()))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&data) {
            if data.len() > pos + 4 + MAX_IMAGE_BYTES {
                return Err(CoreError::Invalid("изображение слишком большое".into()));
            }
        }
        if data.len() > limit {
            return Err(CoreError::Invalid("ответ сервера слишком большой".into()));
        }
    }
    Ok(data)
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_http_response(data: Vec<u8>) -> CoreResult<HttpOutcome> {
    let Some(header_end) = find_header_end(&data) else {
        return Err(CoreError::Protocol(
            "сервер вернул некорректный HTTP-ответ".into(),
        ));
    };
    let head = String::from_utf8_lossy(&data[..header_end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _version = parts.next();
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CoreError::Protocol("сервер вернул некорректный статус".into()))?;
    let mut content_type: Option<String> = None;
    let mut location: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-type" {
                content_type = Some(
                    value
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase(),
                );
            } else if name == "location" {
                location = Some(value.to_string());
            }
        }
    }
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let location =
            location.ok_or_else(|| CoreError::Protocol("перенаправление без адреса".into()))?;
        return Ok(HttpOutcome::Redirect(location));
    }
    if status != 200 {
        return Err(CoreError::Protocol(format!(
            "сервер изображений ответил статусом {status}"
        )));
    }
    let mime = content_type.unwrap_or_default();
    if !mime.starts_with("image/") || mime == "image/svg+xml" || mime.contains("svg") {
        return Err(CoreError::Invalid(
            "ответ не является поддерживаемым изображением".into(),
        ));
    }
    let body = data[header_end + 4..].to_vec();
    if body.len() > MAX_IMAGE_BYTES {
        return Err(CoreError::Invalid("изображение слишком большое".into()));
    }
    let body = if is_chunked(&data[..header_end]) {
        decode_chunked(&body)?
    } else {
        body
    };
    Ok(HttpOutcome::Image { mime, body })
}

fn is_chunked(headers: &[u8]) -> bool {
    let head = String::from_utf8_lossy(headers).to_ascii_lowercase();
    head.contains("transfer-encoding:") && head.contains("chunked")
}

fn decode_chunked(data: &[u8]) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(line_end) = data[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err(CoreError::Protocol("некорректное тело ответа".into()));
        };
        let line = String::from_utf8_lossy(&data[pos..pos + line_end]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| CoreError::Protocol("некорректный размер части ответа".into()))?;
        pos += line_end + 2;
        if size == 0 {
            break;
        }
        if pos + size > data.len() || out.len() + size > MAX_IMAGE_BYTES {
            return Err(CoreError::Invalid("изображение слишком большое".into()));
        }
        out.extend_from_slice(&data[pos..pos + size]);
        pos += size + 2;
    }
    Ok(out)
}

/// Собирает `data:`-URI из MIME-типа и байтов (используется и для CID-картинок).
pub fn data_uri(mime: &str, data: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64_encode(data))
}

pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_and_service_targets() {
        for bad in [
            "http://127.0.0.1/a.png",
            "http://localhost/a.png",
            "http://10.0.0.5/a.png",
            "http://192.168.1.1/a.png",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/a.png",
            "http://[fd00::1]/a.png",
            "file:///c:/secret.png",
            "ftp://example.com/a.png",
            "data:image/png;base64,AAAA",
            "http://intranet/a.png",
        ] {
            assert!(validate_remote_image_url(bad).is_err(), "{bad}");
        }
        assert!(validate_remote_image_url("https://i.scdn.co/image/abc").is_ok());
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_encode(b"M"), "TQ==");
    }

    #[test]
    fn decodes_chunked_body() {
        let body = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body).unwrap(), b"Wikipedia");
    }

    #[test]
    fn loaded_image_survives_resanitization_for_iframe() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/html; charset=utf-8\r\n\r\n",
            "<p><img src=\"https://cdn.example/a.png\" alt=\"A\">",
            "<img src=\"https://cdn.example/broken.png\" alt=\"B\"></p>\r\n",
        );
        let parsed = crate::adapters::mime::parse_message(raw.as_bytes()).unwrap();
        let fragment = parsed.html_safe.unwrap();
        assert!(fragment.contains(BLOCKED_IMAGE_PREFIX));
        let loaded_map = vec![(
            "https://cdn.example/a.png".to_string(),
            "data:image/png;base64,iVBORw0KGgo=".to_string(),
        )];
        let substituted = substitute_loaded_images(&fragment, &loaded_map);
        // Повторная санитизация после подстановки не должна удалять data:URI
        let resanitized = crate::adapters::mime::sanitize_html(&substituted, true);
        assert!(resanitized.contains("data:image/png;base64,iVBORw0KGgo="));
        // Маркер остаётся только у не загрузившейся картинки
        assert_eq!(resanitized.matches("rustmail-blocked,").count(), 1);
        assert!(resanitized.contains("alt=\"A\""));
        // Неудачная картинка остаётся инертным маркером без сетевого URL
        let start = resanitized.find("alt=\"B\"").unwrap();
        let before = &resanitized[..start];
        assert!(before.contains(&format!("src=\"{BLOCKED_IMAGE_PREFIX}")));
        assert!(!resanitized.contains("cdn.example"));
        let doc = format!(
            "<!DOCTYPE html><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; script-src 'none'\"><body>{resanitized}</body>"
        );
        assert!(doc.contains("img-src data:"));
        assert!(doc.contains("data:image/png;base64,iVBORw0KGgo="));
    }
}
