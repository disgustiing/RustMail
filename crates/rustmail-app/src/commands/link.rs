//! Спайк 2.1: единственная точка выхода из письма в интернет.
//!
//! Ссылка из письма — недоверенные данные. Команда разбирает адрес через `url::Url`,
//! пропускает только схемы `http`, `https` и `mailto`, показывает полный адрес в
//! нативном диалоге подтверждения и передаёт его оболочке лишь после согласия
//! пользователя. Frontend своих разрешений на открытие адресов не получает.

use serde::Serialize;
use url::Url;

use super::CommandError;

/// Длиннее этого адрес не бывает у настоящих писем, а всё остальное — попытка
/// раздуть диалог подтверждения.
const MAX_LINK_LEN: usize = 4096;

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LinkDecision {
    /// Пользователь подтвердил, адрес передан оболочке.
    Opened,
    /// Пользователь отказался открывать ссылку.
    Cancelled,
}

#[derive(Debug, Serialize)]
pub struct OpenLinkOutcome {
    pub decision: LinkDecision,
    /// Каноническая форма адреса, которую видел пользователь в диалоге.
    pub href: String,
    pub host: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LinkScheme {
    Http,
    Https,
    Mailto,
}

/// Разобранный адрес. `href` берётся из `Url`, а не из исходной строки: повторная
/// сериализация убирает обходные написания и оставляет одну запись адреса.
#[derive(Debug, PartialEq, Eq)]
pub struct SafeLink {
    pub href: String,
    pub host: Option<String>,
    pub scheme: LinkScheme,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    Empty,
    TooLong,
    ControlChars,
    Unparsable,
    Scheme,
    Credentials,
    NoHost,
    OAuthEndpoint,
}

impl Reject {
    fn code(&self) -> &'static str {
        match self {
            Reject::Empty => "link_empty",
            Reject::TooLong => "link_too_long",
            Reject::ControlChars => "link_control_chars",
            Reject::Unparsable => "link_unparsable",
            Reject::Scheme => "link_scheme",
            Reject::Credentials => "link_credentials",
            Reject::NoHost => "link_no_host",
            Reject::OAuthEndpoint => "oauth_url_rejected",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Reject::Empty => "Пустая ссылка",
            Reject::TooLong => "Ссылка слишком длинная",
            Reject::ControlChars => "В ссылке есть управляющие символы",
            Reject::Unparsable => "Ссылка не разбирается как адрес",
            Reject::Scheme => "Разрешены только адреса http, https и mailto",
            Reject::Credentials => "Адрес с логином и паролем не открывается",
            Reject::NoHost => "У адреса нет хоста",
            Reject::OAuthEndpoint => "Разрешён только адрес авторизации Google по HTTPS",
        }
    }

    fn into_command_error(self) -> CommandError {
        CommandError::new(self.code(), self.message())
    }
}

/// Проверка адреса. Чистая функция без побочных эффектов — её и проверяют тесты.
pub fn parse_link(raw: &str) -> Result<SafeLink, Reject> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Reject::Empty);
    }
    if trimmed.len() > MAX_LINK_LEN {
        return Err(Reject::TooLong);
    }
    // Браузеры вырезают \t, \n и \r из адреса, поэтому `java\tscript:` в HTML
    // выглядит безобидно, но разбирается как `javascript:`. Отсекаем до разбора.
    if trimmed.chars().any(char::is_control) {
        return Err(Reject::ControlChars);
    }

    let url = Url::parse(trimmed).map_err(|_| Reject::Unparsable)?;

    let scheme = match url.scheme() {
        "http" => LinkScheme::Http,
        "https" => LinkScheme::Https,
        "mailto" => LinkScheme::Mailto,
        _ => return Err(Reject::Scheme),
    };

    let host = match scheme {
        LinkScheme::Mailto => None,
        LinkScheme::Http | LinkScheme::Https => {
            if !url.username().is_empty() || url.password().is_some() {
                return Err(Reject::Credentials);
            }
            Some(url.host_str().ok_or(Reject::NoHost)?.to_string())
        }
    };

    Ok(SafeLink {
        href: url.to_string(),
        host,
        scheme,
    })
}

/// Сегмент текстового тела письма: обычный текст или проверенная ссылка.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TextSegment {
    Text { text: String },
    Link { text: String, href: String },
}

/// Находит в обычном тексте URL с разрешёнными схемами (`http`, `https`,
/// `mailto`) и возвращает сегменты для безопасного отображения. Каждый
/// кандидат проходит ту же проверку [`parse_link`], что и ссылки из HTML;
/// неподходящие фрагменты остаются обычным текстом.
pub fn text_segments(text: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut last = 0usize;

    while cursor < bytes.len() {
        let Some((rel, scheme_len)) = find_scheme(&text[cursor..]) else {
            break;
        };
        let start = cursor + rel;
        let boundary_ok = match text[..start].chars().next_back() {
            None => true,
            Some(c) => !(c.is_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '/')),
        };
        if !boundary_ok {
            cursor = start + scheme_len;
            continue;
        }
        let candidate = &text[start..];
        let end = candidate
            .char_indices()
            .find(|(_, c)| {
                c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '`')
            })
            .map(|(idx, _)| idx)
            .unwrap_or(candidate.len());
        let raw = trim_link_end(&candidate[..end]);
        if raw.len() > scheme_len {
            if let Ok(link) = parse_link(raw) {
                if start > last {
                    segments.push(TextSegment::Text {
                        text: text[last..start].to_string(),
                    });
                }
                segments.push(TextSegment::Link {
                    text: raw.to_string(),
                    href: link.href,
                });
                last = start + raw.len();
                cursor = last;
                continue;
            }
        }
        cursor = start + scheme_len;
    }

    if last < text.len() {
        segments.push(TextSegment::Text {
            text: text[last..].to_string(),
        });
    }
    if segments.is_empty() {
        segments.push(TextSegment::Text {
            text: text.to_string(),
        });
    }
    segments
}

/// IPC-обёртка над [`text_segments`]: фронтенд получает готовые сегменты и
/// не разбирает URL самостоятельно.
#[tauri::command]
pub fn split_text_links(text: String) -> Vec<TextSegment> {
    text_segments(&text)
}

fn find_scheme(text: &str) -> Option<(usize, usize)> {
    const SCHEMES: [&str; 3] = ["http://", "https://", "mailto:"];
    let lower = text.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for scheme in SCHEMES {
        if let Some(pos) = lower.find(scheme) {
            if best.is_none_or(|(best_pos, _)| pos < best_pos) {
                best = Some((pos, scheme.len()));
            }
        }
    }
    best
}

fn trim_link_end(raw: &str) -> &str {
    let mut end = raw.len();
    loop {
        let slice = &raw[..end];
        let Some(last) = slice.chars().next_back() else {
            return slice;
        };
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '»' => true,
            ')' => slice.matches('(').count() < slice.matches(')').count(),
            ']' => slice.matches('[').count() < slice.matches(']').count(),
            '}' => slice.matches('{').count() < slice.matches('}').count(),
            _ => false,
        };
        if !strip {
            return slice;
        }
        end -= last.len_utf8();
    }
}

#[tauri::command]
pub async fn open_link(
    href: String,
    message_id: Option<i64>,
    confirmed: Option<bool>,
) -> Result<OpenLinkOutcome, CommandError> {
    let link = parse_link(&href).map_err(|reject| {
        tracing::warn!(
            code = reject.code(),
            message_id = message_id,
            "ссылка из письма отклонена"
        );
        reject.into_command_error()
    })?;

    // Нативное подтверждение показываем, только если пользователь ещё не
    // подтвердил открытие в собственном диалоге приложения (например, отписка).
    let already_confirmed = confirmed.unwrap_or(false);
    if !already_confirmed {
        let question = format!(
            "Открыть ссылку из письма?\n\n{}\n\nАдрес открывается в браузере или почтовом клиенте Windows.",
            link.href
        );

        let confirmed = tauri::async_runtime::spawn_blocking(move || platform::confirm(&question))
            .await
            .unwrap_or(false);

        if !confirmed {
            tracing::info!(
                scheme = ?link.scheme,
                host = link.host.as_deref().unwrap_or(""),
                message_id = message_id,
                "пользователь отказался открывать ссылку"
            );
            return Ok(OpenLinkOutcome {
                decision: LinkDecision::Cancelled,
                href: link.href,
                host: link.host,
            });
        }
    }

    open_validated(&link, message_id)
}

/// Открывает уже проверенную через `parse_link` ссылку без повторного диалога.
pub(crate) fn open_validated(
    link: &SafeLink,
    message_id: Option<i64>,
) -> Result<OpenLinkOutcome, CommandError> {
    platform::open(&link.href).map_err(|error| {
        tracing::error!(%error, "оболочка не смогла открыть адрес");
        CommandError::new("link_open_failed", "Не удалось открыть адрес в системе")
    })?;

    tracing::info!(
        scheme = ?link.scheme,
        host = link.host.as_deref().unwrap_or(""),
        message_id = message_id,
        "ссылка из письма открыта после подтверждения"
    );

    Ok(OpenLinkOutcome {
        decision: LinkDecision::Opened,
        href: link.href.clone(),
        host: link.host.clone(),
    })
}

const MAX_OAUTH_URL_LEN: usize = 4096;
const GOOGLE_OAUTH_HOST: &str = "accounts.google.com";
const GOOGLE_OAUTH_PATH: &str = "/o/oauth2/v2/auth";

/// Узкий allowlist для authorization URL Google OAuth: только HTTPS,
/// `accounts.google.com`, путь `/o/oauth2/v2/auth`, без логина/пароля,
/// порта и фрагмента. Произвольные адреса из frontend сюда не открываются.
pub fn validate_google_oauth_url(raw: &str) -> Result<String, Reject> {
    if raw.is_empty() {
        return Err(Reject::Empty);
    }
    if raw.len() > MAX_OAUTH_URL_LEN {
        return Err(Reject::TooLong);
    }
    if raw.chars().any(char::is_control) {
        return Err(Reject::ControlChars);
    }
    let url = Url::parse(raw).map_err(|_| Reject::Unparsable)?;
    if url.scheme() != "https" {
        return Err(Reject::OAuthEndpoint);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Reject::Credentials);
    }
    if url.host_str() != Some(GOOGLE_OAUTH_HOST)
        || url.port().is_some()
        || url.path() != GOOGLE_OAUTH_PATH
        || url.fragment().is_some()
    {
        return Err(Reject::OAuthEndpoint);
    }
    Ok(url.to_string())
}

/// Открывает проверенный authorization URL Google в системном браузере.
/// Не является IPC-командой: вызывается только из прикладной цепочки OAuth.
pub(crate) fn open_google_oauth_url(raw: &str) -> Result<(), CommandError> {
    let url = validate_google_oauth_url(raw)
        .map_err(|reject| CommandError::new(reject.code(), reject.message()))?;
    platform::open(&url).map_err(|error| {
        tracing::warn!(%error, "оболочка не смогла открыть браузер для OAuth");
        CommandError::new(
            "oauth_browser_failed",
            "Не удалось открыть системный браузер",
        )
    })
}

/// Разбирает и открывает mailto-ссылку отписки после подтверждения в UI.
pub(crate) fn open_mailto_confirmed(
    href: &str,
    message_id: Option<i64>,
) -> Result<OpenLinkOutcome, CommandError> {
    let link = parse_link(href).map_err(|reject| reject.into_command_error())?;
    open_validated(&link, message_id)
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
        SW_SHOWNORMAL,
    };

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Модальный вопрос с ответом по умолчанию «Нет».
    pub fn confirm(question: &str) -> bool {
        let text = wide(question);
        let caption = wide("RustMail");
        let answer = unsafe {
            MessageBoxW(
                GetForegroundWindow(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        answer == IDYES
    }

    /// Тот же вызов оболочки, которым пользуются браузеры и почтовые клиенты.
    pub fn open(url: &str) -> Result<(), String> {
        let verb = wide("open");
        let target = wide(url);
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            Err(format!("ShellExecuteW вернул {}", result as isize))
        } else {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn confirm(_question: &str) -> bool {
        false
    }

    pub fn open(_url: &str) -> Result<(), String> {
        Err("открытие ссылок реализовано только для Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(raw: &str) -> Reject {
        parse_link(raw).expect_err("адрес должен быть отклонён")
    }

    #[test]
    fn http_and_https_are_allowed() {
        let link = parse_link("https://example.org/path?q=1#part").expect("https разрешён");
        assert_eq!(link.scheme, LinkScheme::Https);
        assert_eq!(link.host.as_deref(), Some("example.org"));
        assert_eq!(link.href, "https://example.org/path?q=1#part");

        let link = parse_link("http://example.org").expect("http разрешён");
        assert_eq!(link.scheme, LinkScheme::Http);
    }

    #[test]
    fn mailto_is_allowed_without_host() {
        let link = parse_link("mailto:anna@example.org").expect("mailto разрешён");
        assert_eq!(link.scheme, LinkScheme::Mailto);
        assert_eq!(link.host, None);
        assert_eq!(link.href, "mailto:anna@example.org");
    }

    #[test]
    fn other_schemes_are_rejected() {
        for raw in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "smb://server/share",
            "intent://scan#Intent;scheme=zxing;end",
            "ftp://example.org",
        ] {
            assert_eq!(
                rejected(raw),
                Reject::Scheme,
                "адрес {raw} должен быть отклонён"
            );
        }
    }

    #[test]
    fn control_characters_cannot_disguise_a_scheme() {
        assert_eq!(rejected("java\tscript:alert(1)"), Reject::ControlChars);
        assert_eq!(rejected("java\nscript:alert(1)"), Reject::ControlChars);
        assert_eq!(rejected("https://example.org/\u{0}"), Reject::ControlChars);
    }

    #[test]
    fn credentials_and_hostless_urls_are_rejected() {
        assert_eq!(
            rejected("https://user:pass@example.org/"),
            Reject::Credentials
        );
        assert_eq!(rejected("https://user@example.org/"), Reject::Credentials);
        // Пустой userinfo парсер отбрасывает сам: канонический адрес не содержит
        // учётных данных, поэтому подмены хоста в диалоге подтверждения не будет.
        assert_eq!(
            parse_link("https://@example.org/").expect("пустой userinfo безопасен"),
            SafeLink {
                href: "https://example.org/".to_string(),
                host: Some("example.org".to_string()),
                scheme: LinkScheme::Https,
            }
        );
    }

    #[test]
    fn empty_garbage_and_overlong_links_are_rejected() {
        assert_eq!(rejected("   "), Reject::Empty);
        assert_eq!(rejected("example.org"), Reject::Unparsable);
        assert_eq!(rejected("не адрес"), Reject::Unparsable);
        assert_eq!(
            rejected(&format!("https://example.org/{}", "a".repeat(MAX_LINK_LEN))),
            Reject::TooLong
        );
    }

    fn links(segments: &[TextSegment]) -> Vec<(&str, &str)> {
        segments
            .iter()
            .filter_map(|s| match s {
                TextSegment::Link { text, href } => Some((text.as_str(), href.as_str())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn text_segments_make_plain_urls_clickable() {
        let text = "Смотри https://example.org/page?q=1 и пиши mailto:anna@example.org.";
        let segments = text_segments(text);
        assert_eq!(
            links(&segments),
            vec![
                (
                    "https://example.org/page?q=1",
                    "https://example.org/page?q=1"
                ),
                ("mailto:anna@example.org", "mailto:anna@example.org"),
            ]
        );
        let joined: String = segments
            .iter()
            .map(|s| match s {
                TextSegment::Text { text } | TextSegment::Link { text, .. } => text.as_str(),
            })
            .collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn text_segments_trim_trailing_punctuation_and_brackets() {
        let text = "(см. http://example.org/a(b)c), затем https://example.org/x.";
        let segments = text_segments(text);
        assert_eq!(
            links(&segments),
            vec![
                ("http://example.org/a(b)c", "http://example.org/a(b)c"),
                ("https://example.org/x", "https://example.org/x"),
            ]
        );
        let joined: String = segments
            .iter()
            .map(|s| match s {
                TextSegment::Text { text } | TextSegment::Link { text, .. } => text.as_str(),
            })
            .collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn text_segments_keep_suspicious_and_broken_schemes_as_text() {
        const BAD: &str = concat!(
            "javascript:alert(1) ftp://example.org file:///C:/x ",
            "data:text/html,<script> https:// http:// javascript:",
            "https://user:pass@example.org/"
        );
        let segments = text_segments(BAD);
        assert!(
            links(&segments).is_empty(),
            "ссылок быть не должно: {segments:?}"
        );
        assert_eq!(segments.len(), 1);
        match &segments[0] {
            TextSegment::Text { text } => assert_eq!(text, BAD),
            _ => panic!("ожидался обычный текст"),
        }
    }

    #[test]
    fn text_segments_do_not_match_inside_words() {
        let segments = text_segments("abchttps://example.org и xmailto:a@b.c");
        assert!(links(&segments).is_empty());
    }

    #[test]
    fn canonical_form_hides_punycode_obfuscation() {
        let link = parse_link("HTTPS://Пример.рф/путь").expect("кириллический домен разрешён");
        assert_eq!(link.host.as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        assert_eq!(
            link.href,
            "https://xn--e1afmkfd.xn--p1ai/%D0%BF%D1%83%D1%82%D1%8C"
        );
    }

    #[test]
    fn oauth_url_allowlist_accepts_only_google_auth_endpoint() {
        let ok = "https://accounts.google.com/o/oauth2/v2/auth?client_id=a.b&response_type=code&code_challenge_method=S256&redirect_uri=http%3A%2F%2F127.0.0.1%3A5555%2Fcallback";
        assert_eq!(validate_google_oauth_url(ok).unwrap(), ok);

        for bad in [
            "http://accounts.google.com/o/oauth2/v2/auth?x=1",
            "https://accounts.google.com/o/oauth2/v2/auth?x=1#frag",
            "https://accounts.google.com/o/oauth2/v2/auth/extra",
            "https://accounts.google.com/other",
            "https://evil.example/o/oauth2/v2/auth?x=1",
            "https://accounts.google.com:8443/o/oauth2/v2/auth",
            "https://user:pass@accounts.google.com/o/oauth2/v2/auth",
            "http://127.0.0.1:5555/callback",
            "javascript:alert(1)",
            "",
        ] {
            assert!(
                validate_google_oauth_url(bad).is_err(),
                "должен быть отклонён: {bad}"
            );
        }
    }
}
