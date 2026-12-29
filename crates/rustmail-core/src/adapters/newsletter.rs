//! Распознавание рассылок по заголовкам RFC 2369 / 2919 / 8058.
//!
//! Модуль чистый: получает уже извлечённые из MIME сырые значения заголовков
//! (`List-ID`, `List-Unsubscribe`, `List-Unsubscribe-Post`, `Precedence`,
//! `List-Post`, `List-Help`, `List-Owner`, `List-Archive`) и возвращает
//! нормализованные метаданные, пригодные для хранения и показа. Значения
//! заголовков — недоверенные данные письма: каждое ограничено по длине,
//! проверяется по схеме и не используется без валидации.

use serde::{Deserialize, Serialize};
use url::Url;

/// Максимальная длина сырого значения любого List-* заголовка.
pub const MAX_HEADER_LEN: usize = 2048;
/// Максимальная длина адреса, темы и тела mailto-запроса на отписку.
pub const MAX_MAILTO_ADDRESS: usize = 254;
pub const MAX_MAILTO_SUBJECT: usize = 200;
pub const MAX_MAILTO_BODY: usize = 500;
const MAX_LIST_NAME: usize = 200;
const MAX_LIST_ID: usize = 255;

/// Сырые значения заголовков письма, относящихся к рассылкам.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawListHeaders {
    pub list_id: Vec<String>,
    pub list_unsubscribe: Vec<String>,
    pub list_unsubscribe_post: Vec<String>,
    pub precedence: Vec<String>,
    pub list_post: Vec<String>,
    pub list_help: Vec<String>,
    pub list_owner: Vec<String>,
    pub list_archive: Vec<String>,
}

/// Результат разбора mailto-ссылки отписки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailtoTarget {
    pub address: String,
    pub subject: Option<String>,
    pub body: Option<String>,
}

/// Нормализованные метаданные рассылки, сохраняемые в SQLite.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsletterMeta {
    pub is_newsletter: bool,
    pub list_id: Option<String>,
    pub list_name: Option<String>,
    pub unsubscribe_https: Option<String>,
    pub unsubscribe_mailto: Option<String>,
    pub one_click: bool,
    pub list_archive: Option<String>,
}

/// Есть ли в строке управляющие символы (включая CR/LF) или DEL.
fn has_control_chars(value: &str) -> bool {
    value.chars().any(|ch| ch.is_control())
}

/// Разворачивает переносы строк строки заголовка (RFC 5322 folding) в пробел и
/// ограничивает длину. Превышение лимита — заголовок отбрасывается целиком.
fn normalize_raw(raw: &str) -> Option<String> {
    let unfolded = raw.replace("\r\n", " ").replace(['\n', '\r'], " ");
    // Другие управляющие символы в List-* заголовках недопустимы.
    if unfolded.chars().any(|ch| ch.is_control() && ch != '\t') {
        return None;
    }
    let trimmed = unfolded.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HEADER_LEN {
        return None;
    }
    Some(trimmed.to_string())
}

/// Проверяет HTTPS-URL для открытия/отписки: только `https`, без userinfo,
/// без управляющих символов и пробелов, с непустым хостом.
pub fn validate_https_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HEADER_LEN {
        return None;
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(url.to_string())
}

/// Процентное декодирование query-значения mailto (без превращения `+` в пробел:
/// RFC 2368 не использует application/x-www-form-urlencoded).
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Проверяет адрес почты для mailto-отписки (один `@`, допустимые символы).
pub fn validate_email(raw: &str) -> Option<String> {
    let email = raw.trim();
    if email.is_empty() || email.len() > MAX_MAILTO_ADDRESS || has_control_chars(email) {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return None;
    }
    let local_ok = local.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '.' | '!'
                    | '#'
                    | '$'
                    | '%'
                    | '&'
                    | '\''
                    | '*'
                    | '+'
                    | '-'
                    | '/'
                    | '='
                    | '?'
                    | '^'
                    | '_'
                    | '`'
                    | '{'
                    | '|'
                    | '}'
                    | '~'
            )
    });
    let domain_ok = domain
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-'))
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..");
    if !local_ok || !domain_ok {
        return None;
    }
    Some(email.to_ascii_lowercase())
}

/// Разбирает `mailto:`-ссылку отписки: адрес и только безопасные параметры
/// `subject`/`body` (без управляющих символов, с ограничением длины).
pub fn parse_mailto(raw: &str) -> Option<MailtoTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HEADER_LEN {
        return None;
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if url.scheme() != "mailto" {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() || url.host_str().is_some() {
        return None;
    }
    // Некоторые клиенты пишут `mailto:user@example.com?subject=...`; путь
    // может содержать несколько адресов через запятую — берём только первый.
    let path = percent_decode(url.path())?;
    let first = path.split(',').next().unwrap_or("");
    let address = validate_email(first)?;
    let mut subject = None;
    let mut body = None;
    for (key, value) in url.query_pairs() {
        match key.to_ascii_lowercase().as_str() {
            "subject" if subject.is_none() => {
                if value.chars().any(char::is_control) || value.chars().count() > MAX_MAILTO_SUBJECT
                {
                    return None;
                }
                subject = Some(value.into_owned());
            }
            "body" if body.is_none() => {
                if value.chars().any(char::is_control) || value.chars().count() > MAX_MAILTO_BODY {
                    return None;
                }
                body = Some(value.into_owned());
            }
            // Неизвестные параметры не используются: не пропускаем их в запрос.
            _ => {}
        }
    }
    Some(MailtoTarget {
        address,
        subject,
        body,
    })
}

/// Кандидат на отписку из `List-Unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsubscribeValue {
    Https(String),
    Mailto(MailtoTarget),
}

/// Делит значение `List-Unsubscribe` на токены: `<...>` могут содержать запятые,
/// поэтому разрезаем только по запятым вне угловых скобок.
fn split_unsubscribe_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_angles = false;
    for ch in raw.chars() {
        match ch {
            '<' if !in_angles => {
                in_angles = true;
                current.push(ch);
            }
            '>' if in_angles => {
                in_angles = false;
                current.push(ch);
            }
            ',' if !in_angles => {
                let token = current.trim();
                if !token.is_empty() {
                    tokens.push(token.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let token = current.trim();
    if !token.is_empty() {
        tokens.push(token.to_string());
    }
    tokens
}

/// Разбирает одно или несколько значений `List-Unsubscribe`. Возвращает только
/// валидные https/mailto-кандидаты; запрещённые схемы (`http`, `javascript:`,
/// `data:`, `file:` и т.п.), userinfo и управляющие символы отбрасываются.
pub fn parse_unsubscribe_values(values: &[String]) -> Vec<UnsubscribeValue> {
    let mut out: Vec<UnsubscribeValue> = Vec::new();
    for raw in values {
        let Some(normalized) = normalize_raw(raw) else {
            continue;
        };
        for token in split_unsubscribe_tokens(&normalized) {
            let inner = token
                .strip_prefix('<')
                .and_then(|t| t.strip_suffix('>'))
                .unwrap_or(&token)
                .trim();
            if inner.starts_with("mailto:") {
                if let Some(target) = parse_mailto(inner) {
                    if !out
                        .iter()
                        .any(|item| matches!(item, UnsubscribeValue::Mailto(t) if *t == target))
                    {
                        out.push(UnsubscribeValue::Mailto(target));
                    }
                }
                continue;
            }
            if let Some(url) = validate_https_url(inner) {
                if !out
                    .iter()
                    .any(|item| matches!(item, UnsubscribeValue::Https(u) if *u == url))
                {
                    out.push(UnsubscribeValue::Https(url));
                }
            }
        }
    }
    out
}

/// Нормализует `List-ID` (RFC 2919): `Отображаемое имя <list.example.com>` или
/// просто `list.example.com`. Возвращает (идентификатор, отображаемое имя).
/// Имя показывается как фактические данные заголовка, не как «официальное»
/// название организации, и очищается от управляющих символов.
pub fn normalize_list_id(raw: &str) -> Option<(String, Option<String>)> {
    let normalized = normalize_raw(raw)?;
    let (display, id_part) = match (normalized.find('<'), normalized.rfind('>')) {
        (Some(start), Some(end)) if end > start + 1 => (
            Some(normalized[..start].trim().to_string()),
            normalized[start + 1..end].trim().to_string(),
        ),
        _ => (None, normalized.clone()),
    };
    let id = id_part.to_ascii_lowercase();
    if id.is_empty()
        || id.len() > MAX_LIST_ID
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+'))
        || !id.contains('.')
    {
        return None;
    }
    let name = display.and_then(|raw_name| {
        let cleaned: String = raw_name
            .trim()
            .trim_matches('"')
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MAX_LIST_NAME)
            .collect();
        let cleaned = cleaned.trim().to_string();
        if cleaned.is_empty() || cleaned.eq_ignore_ascii_case(&id) {
            None
        } else {
            Some(cleaned)
        }
    });
    Some((id, name))
}

/// Подтверждает ли `List-Unsubscribe-Post` поддержку RFC 8058 One-Click.
pub fn has_one_click_post(values: &[String]) -> bool {
    values.iter().any(|raw| {
        normalize_raw(raw).is_some_and(|value| {
            let compact: String = value
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            compact == "list-unsubscribe=one-click"
        })
    })
}

/// Классифицирует письмо по комбинации List-* заголовков и возвращает
/// нормализованные метаданные.
///
/// Консервативные правила: рассылкой считается письмо с валидным `List-ID`,
/// либо с подтверждённым RFC 8058 One-Click (`List-Unsubscribe-Post` +
/// валидный HTTPS `List-Unsubscribe`), либо с валидным `List-Unsubscribe`
/// вместе с `Precedence: bulk/list/junk` или `List-Post`. Одиночный
/// `List-Unsubscribe` (или один `Precedence`, или один `List-Help`) без
/// сочетания признаков рассылкой не считается.
pub fn classify(headers: &RawListHeaders) -> NewsletterMeta {
    let mut meta = NewsletterMeta::default();

    for raw in &headers.list_id {
        if let Some((id, name)) = normalize_list_id(raw) {
            meta.list_id = Some(id);
            meta.list_name = name;
            break;
        }
    }

    let candidates = parse_unsubscribe_values(&headers.list_unsubscribe);
    let mut mailto: Option<MailtoTarget> = None;
    for candidate in candidates {
        match candidate {
            UnsubscribeValue::Https(url) => {
                if meta.unsubscribe_https.is_none() {
                    meta.unsubscribe_https = Some(url);
                }
            }
            UnsubscribeValue::Mailto(target) => {
                if mailto.is_none() {
                    mailto = Some(target);
                }
            }
        }
    }
    if let Some(target) = mailto {
        // В колонке храним исходный mailto-адрес; детали запроса
        // пересобираются из него при подготовке отписки.
        meta.unsubscribe_mailto = Some(build_mailto_link(&target));
    }

    let has_unsubscribe = meta.unsubscribe_https.is_some() || meta.unsubscribe_mailto.is_some();
    meta.one_click =
        has_one_click_post(&headers.list_unsubscribe_post) && meta.unsubscribe_https.is_some();

    let precedence_bulk = headers.precedence.iter().any(|raw| {
        normalize_raw(raw).is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "bulk" | "list" | "junk"
            )
        })
    });
    let has_list_post = headers
        .list_post
        .iter()
        .any(|raw| normalize_raw(raw).is_some());

    meta.is_newsletter = meta.list_id.is_some()
        || meta.one_click
        || (has_unsubscribe && (precedence_bulk || has_list_post));

    for raw in &headers.list_archive {
        if let Some(cleaned) = normalize_raw(raw) {
            let inner = cleaned
                .strip_prefix('<')
                .and_then(|v| v.strip_suffix('>'))
                .unwrap_or(cleaned.as_str())
                .trim();
            if let Some(url) = validate_https_url(inner) {
                meta.list_archive = Some(url);
                break;
            }
        }
    }

    meta
}

/// Собирает нормализованную `mailto:`-ссылку из проверенных частей.
pub fn build_mailto_link(target: &MailtoTarget) -> String {
    let mut link = format!("mailto:{}", target.address);
    let mut sep = '?';
    if let Some(subject) = &target.subject {
        link.push(sep);
        sep = '&';
        link.push_str("subject=");
        link.push_str(&percent_encode(subject));
    }
    if let Some(body) = &target.body {
        link.push(sep);
        link.push_str("body=");
        link.push_str(&percent_encode(body));
    }
    link
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Пересобирает проверенный `mailto:`-запрос из сохранённой ссылки. Возвращает
/// `None`, если сохранённое значение повреждено или не прошло проверку.
pub fn mailto_from_stored(raw: &str) -> Option<MailtoTarget> {
    parse_mailto(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers() -> RawListHeaders {
        RawListHeaders::default()
    }

    #[test]
    fn valid_list_id_with_display_name() {
        let mut h = headers();
        h.list_id = vec!["\"Example Weekly\" <weekly.example.com>".into()];
        let meta = classify(&h);
        assert!(meta.is_newsletter);
        assert_eq!(meta.list_id.as_deref(), Some("weekly.example.com"));
        assert_eq!(meta.list_name.as_deref(), Some("Example Weekly"));
    }

    #[test]
    fn bare_list_id_is_normalized() {
        let mut h = headers();
        h.list_id = vec!["News.Lists.Example.COM".into()];
        let meta = classify(&h);
        assert_eq!(meta.list_id.as_deref(), Some("news.lists.example.com"));
        assert_eq!(meta.list_name, None);
    }

    #[test]
    fn missing_list_id_and_no_signals_is_not_newsletter() {
        let meta = classify(&headers());
        assert!(!meta.is_newsletter);
        assert_eq!(meta.list_id, None);
    }

    #[test]
    fn invalid_and_too_long_list_id_rejected() {
        let mut h = headers();
        h.list_id = vec![
            "<".into(),
            "<bad id space>".into(),
            format!("<{}>", "a".repeat(MAX_HEADER_LEN)),
            "no-dot".into(),
        ];
        let meta = classify(&h);
        assert_eq!(meta.list_id, None);
        assert!(!meta.is_newsletter);

        h.list_id = vec!["ok.example.com".into(), "second.example.com".into()];
        let meta = classify(&h);
        assert_eq!(meta.list_id.as_deref(), Some("ok.example.com"));
    }

    #[test]
    fn ordinary_personal_mail_not_newsletter() {
        let mut h = headers();
        h.precedence = vec!["bulk".into()];
        assert!(!classify(&h).is_newsletter);
        h.precedence.clear();
        h.list_help = vec!["<mailto:help@example.com>".into()];
        assert!(!classify(&h).is_newsletter);
        // Один List-Unsubscribe без подтверждающих признаков — не рассылка.
        h.list_unsubscribe = vec!["<https://example.com/unsub>".into()];
        let meta = classify(&h);
        assert!(!meta.is_newsletter);
        assert!(meta.unsubscribe_https.is_some());
    }

    #[test]
    fn list_unsubscribe_with_bulk_or_list_post_is_newsletter() {
        let mut h = headers();
        h.list_unsubscribe = vec!["<https://example.com/unsub>".into()];
        h.precedence = vec!["Bulk".into()];
        assert!(classify(&h).is_newsletter);

        let mut h2 = headers();
        h2.list_unsubscribe = vec!["<https://example.com/unsub>".into()];
        h2.list_post = vec!["<mailto:list@example.com>".into()];
        assert!(classify(&h2).is_newsletter);
    }

    #[test]
    fn multiple_list_unsubscribe_values_pick_first_valid_of_each_kind() {
        let mut h = headers();
        h.list_unsubscribe = vec![
            "<mailto:unsub@example.com?subject=unsubscribe>, <https://example.com/u?id=1>".into(),
            "<https://example.com/second>, <mailto:second@example.com>".into(),
        ];
        let meta = classify(&h);
        assert_eq!(
            meta.unsubscribe_https.as_deref(),
            Some("https://example.com/u?id=1")
        );
        assert_eq!(
            meta.unsubscribe_mailto.as_deref(),
            Some("mailto:unsub@example.com?subject=unsubscribe")
        );
    }

    #[test]
    fn forbidden_schemes_and_userinfo_rejected() {
        let values = vec![
            "<javascript:alert(1)>".to_string(),
            "<data:text/html,x>".to_string(),
            "<file:///etc/passwd>".to_string(),
            "<http://example.com/unsub>".to_string(),
            "<https://user:pass@example.com/unsub>".to_string(),
            "<https://user@example.com/unsub>".to_string(),
            "<https://example.com/un\u{0007}sub>".to_string(),
            "<https://example.com/a b>".to_string(),
            "not a url".to_string(),
        ];
        assert!(parse_unsubscribe_values(&values).is_empty());
    }

    #[test]
    fn https_url_accepted() {
        let out = parse_unsubscribe_values(&["<https://lists.example.com/unsub?t=abc>".into()]);
        assert_eq!(
            out,
            vec![UnsubscribeValue::Https(
                "https://lists.example.com/unsub?t=abc".into()
            )]
        );
    }

    #[test]
    fn mailto_with_subject_and_body_parsed() {
        let values = vec![
            "<mailto:unsub@example.com?subject=unsubscribe%20me&body=please%0Aleave>".to_string(),
        ];
        // %0A (перевод строки) в теле запрещён — запрос отклоняется.
        assert!(parse_unsubscribe_values(&values).is_empty());

        let target =
            parse_mailto("mailto:Unsub@Example.com?subject=unsubscribe&body=please").unwrap();
        assert_eq!(target.address, "unsub@example.com");
        assert_eq!(target.subject.as_deref(), Some("unsubscribe"));
        assert_eq!(target.body.as_deref(), Some("please"));
        assert_eq!(
            parse_mailto("mailto:unsub@example.com?subject=hi%0D%0ABcc:evil@x.com"),
            None
        );
        assert_eq!(parse_mailto("mailto:not-an-email"), None);
        assert!(parse_mailto("mailto:a@b.com?body=").is_some());
    }

    #[test]
    fn one_click_requires_post_header_and_https() {
        let mut h = headers();
        h.list_id = vec!["news.example.com".into()];
        h.list_unsubscribe = vec!["<https://example.com/unsub>".into()];
        assert!(!classify(&h).one_click);

        h.list_unsubscribe_post = vec!["List-Unsubscribe=One-Click".into()];
        let meta = classify(&h);
        assert!(meta.one_click);

        // Без HTTPS One-Click не подтверждён, даже если заголовок есть.
        let mut only_mailto = headers();
        only_mailto.list_unsubscribe = vec!["<mailto:u@example.com>".into()];
        only_mailto.list_unsubscribe_post = vec!["List-Unsubscribe=One-Click".into()];
        assert!(!classify(&only_mailto).one_click);
    }

    #[test]
    fn one_click_alone_is_newsletter() {
        let mut h = headers();
        h.list_unsubscribe = vec!["<https://example.com/unsub>".into()];
        h.list_unsubscribe_post = vec!["List-Unsubscribe=One-Click".into()];
        assert!(classify(&h).is_newsletter);
    }

    #[test]
    fn archive_only_https() {
        let mut h = headers();
        h.list_id = vec!["news.example.com".into()];
        h.list_archive = vec!["<http://example.com/archive>".into()];
        assert_eq!(classify(&h).list_archive, None);
        h.list_archive = vec!["<https://example.com/archive>".into()];
        assert_eq!(
            classify(&h).list_archive.as_deref(),
            Some("https://example.com/archive")
        );
    }

    #[test]
    fn control_chars_and_oversized_headers_ignored() {
        let mut h = headers();
        h.list_id = vec!["bad\u{0001}id.example.com".into()];
        h.list_unsubscribe = vec![format!("<https://example.com/{}>", "a".repeat(3000))];
        let meta = classify(&h);
        assert!(!meta.is_newsletter);
        assert!(meta.unsubscribe_https.is_none());
    }
}
