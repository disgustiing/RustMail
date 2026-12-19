//! Разбор MIME письма: метаданные, текст, санитизированный HTML и вложения.

use std::borrow::Cow;

use mail_parser::{HeaderName, MessageParser, PartKind, PartRole};

use crate::adapters::newsletter::{classify, NewsletterMeta, RawListHeaders};
use crate::domain::message::Address;
use crate::error::{CoreError, CoreResult};

/// Версия правил санитизации и классификации вложений, сохраняется вместе с
/// телом письма. 4: `is_inline`/`has_attachments` учитывают только реально
/// встроенные в HTML CID-картинки; остальные части — обычные вложения.
pub const SANITIZER_VERSION: i64 = 4;

/// Версия правил распознавания рассылок (этап 6.7). Письма с меньшей версией
/// обновляются лениво при открытии.
pub const NEWSLETTER_VERSION: i64 = 1;

#[derive(Debug, Clone)]
pub struct ParsedAttachment {
    pub part_path: String,
    pub filename: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub content_id: Option<String>,
    pub is_inline: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedMessage {
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub date_ts: Option<i64>,
    pub html_safe: Option<String>,
    pub text_plain: String,
    pub snippet: String,
    pub has_remote_content: bool,
    pub attachments: Vec<ParsedAttachment>,
    pub newsletter: NewsletterMeta,
}

/// Единая семантика обычного вложения: оно показывается в списке файлов и
/// доступно для сохранения, поэтому даёт скрепку. Встроенное CID-изображение
/// (`is_inline` + Content-ID) уже отображено в HTML и обычным вложением не
/// считается.
pub fn is_regular_attachment(is_inline: bool, content_id: Option<&str>) -> bool {
    !(is_inline && content_id.is_some())
}

impl ParsedMessage {
    pub fn has_attachments(&self) -> bool {
        self.attachments
            .iter()
            .any(|a| is_regular_attachment(a.is_inline, a.content_id.as_deref()))
    }
}

/// Ссылается ли HTML письма на ресурс `cid:<content_id>`.
fn cid_referenced(html: &str, content_id: &str) -> bool {
    let html = html.to_ascii_lowercase();
    let needle = format!("cid:{}", content_id.to_ascii_lowercase());
    let mut offset = 0;
    while let Some(found) = html[offset..].find(&needle) {
        let end = offset + found + needle.len();
        let boundary_ok = html[end..]
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '@' | '.' | '_' | '-')));
        if boundary_ok {
            return true;
        }
        offset = end;
    }
    false
}

/// Разбирает сырое RFC 5322 письмо и безопасно подготавливает HTML/текст.
pub fn parse_message(raw: &[u8]) -> CoreResult<ParsedMessage> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| CoreError::Protocol("не удалось разобрать MIME письма".into()))?;

    let subject = message.subject().unwrap_or("").to_string();
    let from = message
        .from()
        .and_then(|list| list.mailboxes().next())
        .map(mailbox_to_address)
        .unwrap_or(Address {
            name: None,
            email: String::new(),
        });
    let to = collect_addresses(message.to());
    let cc = collect_addresses(message.cc());
    let message_id = message.message_id().map(str::to_string);
    let in_reply_to = message
        .in_reply_to()
        .and_then(|list| list.iter().next().map(|v| v.to_string()));
    let references = message
        .references()
        .map(|list| list.iter().map(|v| v.to_string()).collect())
        .unwrap_or_default();
    let date_ts = message.date().map(|d| d.to_timestamp());

    let raw_html = message
        .html_body()
        .next()
        .filter(|part| matches!(part.kind(), mail_parser::PartKind::Html))
        .and_then(|part| part.text().map(|h| h.into_owned()));
    let has_remote_content = raw_html.as_deref().is_some_and(has_remote_urls);
    let html_safe = raw_html.as_deref().map(|html| sanitize_html(html, true));

    let text_plain = match message.body_text(0) {
        Some(text) => text.into_owned(),
        None => match &raw_html {
            Some(html) => html2text::from_read(html.as_bytes(), 80).unwrap_or_default(),
            None => String::new(),
        },
    };
    let snippet = build_snippet(&text_plain);

    // Роли mail-parser 1.0.6: `Attachment` — обычные вложения; `MediaBody` —
    // медиа из тела (inline-картинки multipart/related с Content-ID или без
    // имени файла), их attachments() не возвращает; `Dropped` — части без
    // роли, тоже отсутствующие в attachments(). Берём `Attachment | MediaBody`
    // и `Dropped`, кроме текстовых/HTML-частей (дубли альтернативных тел).
    // Текст и HTML тел (`TextBody`, `HtmlBody`, `CopiedBody`) и контейнеры не
    // входят. Inline-статус определяется ниже по Content-Disposition + CID.
    let parts: Vec<_> = message
        .parts()
        .filter(|part| match part.role() {
            PartRole::Attachment | PartRole::MediaBody => true,
            PartRole::Dropped => !matches!(part.kind(), PartKind::Text | PartKind::Html),
            _ => false,
        })
        .filter(|part| !is_signature_part(part))
        .collect();
    let mut attachments = Vec::new();
    for (index, part) in parts.into_iter().enumerate() {
        let mime = part
            .content_type()
            .map(|ct| format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("octet-stream")))
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let content_id = part
            .content_id()
            .map(|v| v.trim_matches(['<', '>']).trim().to_string())
            .filter(|v| !v.is_empty());
        // Встроенным изображением считается только inline-часть с Content-ID,
        // на которую реально ссылается HTML (`cid:...`). Обычное вложение (даже
        // картинка с Content-ID и Content-Disposition: attachment), а также
        // inline-часть без CID или без ссылки из HTML остаются обычными
        // вложениями и доступны для сохранения.
        let is_inline = part.is_inline()
            && content_id.as_deref().is_some_and(|cid| {
                raw_html
                    .as_deref()
                    .is_some_and(|html| cid_referenced(html, cid))
            });
        let filename = sanitize_attachment_filename_kind(part.attachment_name(), index, is_inline);
        attachments.push(ParsedAttachment {
            part_path: format!("part-{}", index + 1),
            filename,
            mime,
            data: part.decoded().into_owned(),
            content_id,
            is_inline,
        });
    }

    let newsletter = classify(&extract_list_headers(&message));

    Ok(ParsedMessage {
        subject,
        from,
        to,
        cc,
        message_id,
        in_reply_to,
        references,
        date_ts,
        html_safe,
        text_plain,
        snippet,
        has_remote_content,
        attachments,
        newsletter,
    })
}

/// Извлекает сырые значения List-* заголовков для классификации рассылки.
/// Значения не интерпретируются здесь: проверка и нормализация — в
/// `adapters::newsletter`.
fn extract_list_headers(message: &mail_parser::Message<'_>) -> RawListHeaders {
    let headers = message.headers();
    let collect = |name: HeaderName<'static>| -> Vec<String> {
        headers
            .all(name)
            .map(|header| String::from_utf8_lossy(header.raw_value()).into_owned())
            .collect()
    };
    RawListHeaders {
        list_id: collect(HeaderName::ListId),
        list_unsubscribe: collect(HeaderName::ListUnsubscribe),
        list_unsubscribe_post: collect(HeaderName::ListUnsubscribePost),
        precedence: collect(HeaderName::Precedence),
        list_post: collect(HeaderName::ListPost),
        list_help: collect(HeaderName::ListHelp),
        list_owner: collect(HeaderName::ListOwner),
        list_archive: collect(HeaderName::ListArchive),
    }
}

/// Очищает имя вложения для отображения и использования как имени файла:
/// отбрасывает каталоги (`/`, `\`), управляющие символы и запрещённые в Windows
/// символы, ограничивает длину; при пустом результате даёт «Вложение N».
pub fn sanitize_attachment_filename(raw: Option<&str>, index: usize) -> String {
    sanitize_attachment_filename_kind(raw, index, false)
}

/// То же, что `sanitize_attachment_filename`: запасное имя всегда «Вложение N».
pub fn sanitize_attachment_filename_kind(
    raw: Option<&str>,
    index: usize,
    _is_inline_image: bool,
) -> String {
    let fallback = format!("Вложение {}", index + 1);
    let Some(raw) = raw else {
        return fallback;
    };
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return fallback;
    }
    let mut result: String = trimmed.chars().take(180).collect();
    let stem = result
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        result.insert(0, '_');
    }
    result
}

fn mailbox_to_address(m: mail_parser::Mailbox<'_>) -> Address {
    Address {
        name: m.name().map(str::to_string),
        email: m.address().unwrap_or("").to_string(),
    }
}

fn collect_addresses(list: Option<mail_parser::AddressList<'_>>) -> Vec<Address> {
    list.map(|l| l.mailboxes().map(mailbox_to_address).collect())
        .unwrap_or_default()
}

fn has_remote_urls(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("src=\"http://")
        || lower.contains("src='http://")
        || lower.contains("src=\"https://")
        || lower.contains("src='https://")
        || lower.contains("url(http://")
        || lower.contains("url(https://")
        || lower.contains("@import")
}

/// Префикс заблокированной внешней картинки: URL не удаляется из документа
/// (чтобы его можно было загрузить по явному запросу), а заменяется на
/// инертный `data:`-маркер с hex-кодированным исходным адресом. Сеть не
/// запрашивается: CSP `img-src data:` и сам маркер не являются картинкой.
pub const BLOCKED_IMAGE_PREFIX: &str = "data:application/x-rustmail-blocked,";

pub fn encode_blocked_image_url(url: &str) -> String {
    let mut out = String::with_capacity(BLOCKED_IMAGE_PREFIX.len() + url.len() * 2);
    out.push_str(BLOCKED_IMAGE_PREFIX);
    for byte in url.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn decode_blocked_image_url(value: &str) -> Option<String> {
    let hex = value.trim().strip_prefix(BLOCKED_IMAGE_PREFIX)?;
    if hex.len() % 2 != 0 || hex.len() > 8192 {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        bytes.push((hi * 16 + lo) as u8);
    }
    String::from_utf8(bytes).ok()
}

/// Санитизирует HTML: разрешённый набор тегов/атрибутов ammonia, без скриптов,
/// обработчиков событий. Внешние `http(s)` картинки заменяются на инертный
/// маркер `BLOCKED_IMAGE_PREFIX` (URL сохраняется закодированным); `cid:` и
/// `data:` остаются.
pub fn sanitize_html(html: &str, _strip_remote: bool) -> String {
    let mut builder = ammonia::Builder::default();
    builder.link_rel(Some("noopener noreferrer nofollow"));
    // ammonia отбрасывает атрибуты с неразрешённой схемой ДО attribute_filter,
    // поэтому `data:` и `cid:` нужно сначала разрешить, а затем ограничить
    // фильтром: они допустимы только в `img src` в безопасном виде.
    builder.add_url_schemes(&["data", "cid"]);
    builder.attribute_filter(move |element, attribute, value| {
        let v = value.trim().to_ascii_lowercase();
        if element == "img" && attribute == "src" {
            if v.starts_with("http://") || v.starts_with("https://") {
                return Some(Cow::Owned(encode_blocked_image_url(value.trim())));
            }
            if v.starts_with("cid:") {
                return Some(Cow::Borrowed(value));
            }
            if v.starts_with(BLOCKED_IMAGE_PREFIX) {
                return Some(Cow::Borrowed(value));
            }
            if v.starts_with("data:image/") && !v.starts_with("data:image/svg") {
                return Some(Cow::Borrowed(value));
            }
            return None;
        }
        if v.starts_with("data:") || v.starts_with("cid:") {
            return None;
        }
        Some(Cow::Borrowed(value))
    });
    builder.clean(html).to_string()
}

/// Подставляет data-URI вместо `cid:`-ссылок в `<img src="cid:...">`.
/// `images` — пары (нормализованный Content-ID, data-URI). Ненайденные cid
/// остаются как есть (браузер не загрузит их, сети нет).
pub fn inline_cid_images(html: &str, images: &[(String, String)]) -> String {
    if images.is_empty() || !html.to_ascii_lowercase().contains("cid:") {
        return html.to_string();
    }
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut last = 0usize;
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find("<img") {
        let tag_start = search + rel;
        let Some(close_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + close_rel + 1;
        let tag_lower = &lower[tag_start..tag_end];
        if let Some(src_pos) = tag_lower.find("src=") {
            let abs = tag_start + src_pos + 4;
            let quote = bytes.get(abs).copied();
            if matches!(quote, Some(b'"') | Some(b'\'')) {
                let q = quote.unwrap();
                let value_start = abs + 1;
                if let Some(end_rel) = bytes[value_start..tag_end].iter().position(|b| *b == q) {
                    let value_end = value_start + end_rel;
                    let value = &html[value_start..value_end];
                    if value.len() > 4 && value[..4].eq_ignore_ascii_case("cid:") {
                        let raw_id = &value[4..];
                        let id = raw_id.trim().trim_matches(['<', '>']).to_ascii_lowercase();
                        if let Some((_, data_uri)) = images
                            .iter()
                            .find(|(cid, _)| cid.to_ascii_lowercase() == id)
                        {
                            out.push_str(&html[last..value_start]);
                            out.push_str(data_uri);
                            last = value_end;
                        }
                    }
                }
            }
        }
        search = tag_end;
    }
    out.push_str(&html[last..]);
    out
}

/// Превращает простой текст в безопасный HTML (экранирование + переносы строк).
pub fn plain_to_safe_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        "<div class=\"plain\">{}</div>",
        escaped.replace('\n', "<br>\n")
    )
}

/// Служебные подписи S/MIME и PGP (multipart/signed) не являются вложениями
/// для пользователя.
fn is_signature_part(part: &mail_parser::MessagePart<'_>) -> bool {
    let Some(ct) = part.content_type() else {
        return false;
    };
    ct.ctype().eq_ignore_ascii_case("application")
        && matches!(
            ct.subtype()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "pgp-signature" | "pkcs7-signature" | "x-pkcs7-signature"
        )
}

fn build_snippet(text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut snippet: String = normalized.chars().take(200).collect();
    if normalized.chars().count() > 200 {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = concat!(
        "From: Alice <alice@example.com>\r\n",
        "To: Bob <bob@example.com>\r\n",
        "Subject: =?UTF-8?B?0J/RgNC40LLQtdGC?=\r\n",
        "Message-ID: <m1@example.com>\r\n",
        "References: <root@example.com> <m1@example.com>\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"b\"\r\n",
        "\r\n",
        "--b\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "\r\n",
        "<p>Hello <b>world</b></p><script>alert(1)</script><img src=\"https://track.example/x.png\">\r\n",
        "--b\r\n",
        "Content-Type: application/octet-stream; name=\"file.bin\"\r\n",
        "Content-Disposition: attachment; filename=\"file.bin\"\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "AQID\r\n",
        "--b--\r\n",
    );

    #[test]
    fn parses_metadata_html_and_attachments() {
        let parsed = parse_message(RAW.as_bytes()).unwrap();
        assert_eq!(parsed.subject, "Привет");
        assert_eq!(parsed.from.email, "alice@example.com");
        assert_eq!(parsed.to[0].email, "bob@example.com");
        assert_eq!(parsed.references.len(), 2);
        let html = parsed.html_safe.unwrap();
        assert!(html.contains("Hello"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("track.example"));
        assert!(parsed.has_remote_content);
        assert!(parsed.text_plain.contains("Hello world"));
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "file.bin");
        assert_eq!(parsed.attachments[0].data, vec![1, 2, 3]);
    }

    #[test]
    fn attachment_filenames_are_decoded_and_sanitized() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n",
            "\r\n",
            "--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody\r\n",
            "--b\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename*=UTF-8''%D0%BE%D1%82%D1%87%D1%91%D1%82.pdf\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/octet-stream\r\n",
            "Content-Disposition: attachment; filename=\"=?UTF-8?B?0LTQvtC60YPQvNC10L3Rgi50eHQ=?=\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/octet-stream\r\n",
            "Content-Disposition: attachment; filename=\"../../evil\\\\path.bin\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/octet-stream\r\n",
            "Content-Disposition: attachment\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 4);
        assert_eq!(parsed.attachments[0].filename, "отчёт.pdf");
        assert_eq!(parsed.attachments[1].filename, "документ.txt");
        assert_eq!(parsed.attachments[2].filename, "path.bin");
        assert_eq!(parsed.attachments[3].filename, "Вложение 4");
    }

    #[test]
    fn plain_text_message_has_no_html() {
        let raw = "From: a@example.com\r\nSubject: Test\r\n\r\nBody text\r\n";
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert!(parsed.html_safe.is_none());
        assert_eq!(parsed.text_plain.trim(), "Body text");
        assert!(!parsed.has_attachments());
    }

    #[test]
    fn sanitize_keeps_cid_and_data_images_but_blocks_data_links() {
        let raw = concat!(
            "<p><img src=\"cid:logo@x\" alt=\"logo\">",
            "<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"inline\">",
            "<a href=\"data:text/html,%3Cscript%3Ealert(1)%3C/script%3E\">bad</a>",
            "<img src=\"data:image/svg+xml;base64,PHN2Zz4=\" alt=\"svg\">",
            "<img src=\"https://track.example/x.png\" alt=\"ext\"></p>",
        );
        let html = sanitize_html(raw, true);
        assert!(html.contains("cid:logo@x"));
        assert!(html.contains("data:image/png;base64,iVBORw0KGgo="));
        assert!(!html.contains("data:text/html"));
        assert!(!html.contains("image/svg"));
        assert!(html.contains(BLOCKED_IMAGE_PREFIX));
        assert!(!html.contains("track.example"));
    }

    #[test]
    fn blocked_marker_decodes_to_original_url() {
        let html = sanitize_html(
            "<img src=\"https://track.example/x.png\" alt=\"ext\">",
            true,
        );
        let start = html.find("src=\"").unwrap() + 5;
        let end = html[start..].find('"').unwrap() + start;
        assert_eq!(
            decode_blocked_image_url(&html[start..end]).as_deref(),
            Some("https://track.example/x.png")
        );
    }

    #[test]
    fn inline_and_regular_attachments_are_classified() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n",
            "\r\n",
            "--b\r\nContent-Type: multipart/related; boundary=\"r\"\r\n\r\n",
            "--r\r\nContent-Type: text/html\r\n\r\n",
            "<p><img src=\"cid:logo@x\"><img src=\"https://cdn.example/a.png\"></p>\r\n",
            "--r\r\nContent-Type: image/png\r\n",
            "Content-Disposition: inline; filename=\"logo.png\"\r\n",
            "Content-ID: <logo@x>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--r--\r\n",
            "--b\r\nContent-Type: image/jpeg\r\n",
            "Content-Disposition: attachment; filename=\"photo.jpg\"\r\n",
            "Content-ID: <photo@x>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=\"doc.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: image/png\r\n",
            "Content-Disposition: attachment; filename=\"photo2.png\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        let html = parsed.html_safe.clone().unwrap();
        assert!(html.contains("cid:logo@x"));
        assert!(html.contains(BLOCKED_IMAGE_PREFIX));
        assert_eq!(parsed.attachments.len(), 4);
        assert!(parsed.attachments[0].is_inline);
        assert_eq!(parsed.attachments[0].content_id.as_deref(), Some("logo@x"));
        assert!(!parsed.attachments[1].is_inline);
        assert_eq!(parsed.attachments[1].filename, "photo.jpg");
        assert!(!parsed.attachments[2].is_inline);
        assert_eq!(parsed.attachments[2].filename, "doc.pdf");
        assert!(!parsed.attachments[3].is_inline);
    }

    #[test]
    fn sanitize_html_keeps_foster_parented_table_content_and_strips_active_markup() {
        // Посторонние элементы прямо внутри table/tr заставляют html5ever
        // включать foster parenting (и писать предупреждение в лог).
        let html = concat!(
            "<table>",
            "<div onclick=\"evil()\">text<script>alert(1)</script></div>",
            "<tr><td>",
            "<table><span><a href=\"javascript:evil()\">x</a>",
            "<img src=\"http://evil.example/i.png\" onerror=evil()></span></table>",
            "</td></tr></table>",
        );
        let out = sanitize_html(html, true);
        assert!(!out.contains("<script"));
        assert!(!out.contains("onclick"));
        assert!(!out.contains("onerror"));
        assert!(!out.contains("javascript:"));
        assert!(!out.contains("alert(1)"));
        assert!(out.contains("<table"));
        assert!(out.contains("text"));
        assert!(out.contains(">x</a>"));
        assert!(out.contains("rustmail-blocked"));
    }

    #[test]
    fn dropped_inline_cid_image_without_filename_is_kept() {
        // mail-parser 1.0.x отбрасывает inline-часть без имени файла в
        // multipart/mixed, когда в письме есть и text, и html.
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n",
            "\r\n",
            "--b\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n",
            "--a\r\nContent-Type: text/plain\r\n\r\nПривет\r\n",
            "--a\r\nContent-Type: text/html\r\n\r\n",
            "<p>Привет <img src=\"cid:pic@x\"></p>\r\n",
            "--a--\r\n",
            "--b\r\nContent-Type: image/png\r\n",
            "Content-Disposition: inline\r\n",
            "Content-ID: <pic@x>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].mime, "image/png");
        assert_eq!(parsed.attachments[0].data, vec![1, 2, 3]);
        assert_eq!(parsed.attachments[0].content_id.as_deref(), Some("pic@x"));
        assert!(parsed.attachments[0].is_inline);
        // Скрепка означает обычное вложение; встроенная CID-картинка — нет.
        assert!(!parsed.has_attachments());
    }

    #[test]
    fn related_cid_image_is_inline_not_regular_and_attachment_image_stays_regular() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"r\"\r\n",
            "\r\n",
            "--r\r\nContent-Type: text/html\r\n\r\n",
            "<p><img src=\"cid:logo@x\"></p>\r\n",
            "--r\r\nContent-Type: image/png\r\n",
            "Content-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--r\r\nContent-Type: image/jpeg\r\n",
            "Content-Disposition: attachment; filename=\"photo.jpg\"\r\n",
            "Content-ID: <photo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nBAUG\r\n",
            "--r--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 2);
        let inline = parsed
            .attachments
            .iter()
            .find(|a| a.content_id.as_deref() == Some("logo@x"))
            .unwrap();
        assert!(inline.is_inline);
        let regular = parsed
            .attachments
            .iter()
            .find(|a| a.filename == "photo.jpg")
            .unwrap();
        assert!(!regular.is_inline);
    }

    #[test]
    fn smime_and_pgp_signature_parts_are_not_attachments() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/signed; boundary=\"s\"\r\n",
            "\r\n",
            "--s\r\nContent-Type: text/plain\r\n\r\nПривет\r\n",
            "--s\r\nContent-Type: application/pgp-signature\r\n\r\n",
            "-----BEGIN PGP SIGNATURE-----\r\nAAAA\r\n--s--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert!(parsed.attachments.is_empty());
        assert!(!parsed.has_attachments());
    }

    #[test]
    fn plain_and_html_bodies_are_not_reported_as_attachments() {
        let raw = concat!(
            "From: a@example.com\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=\"a\"\r\n",
            "\r\n",
            "--a\r\nContent-Type: text/plain\r\n\r\nПривет\r\n",
            "--a\r\nContent-Type: text/html\r\n\r\n<p>Привет</p>\r\n",
            "--a--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert!(parsed.attachments.is_empty());
        assert!(!parsed.has_attachments());
    }

    fn assert_consistent(parsed: &ParsedMessage) {
        let regular = parsed.attachments.iter().any(|a| !a.is_inline);
        assert_eq!(parsed.has_attachments(), regular);
    }

    #[test]
    fn mixed_with_regular_file_has_attachment() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain\r\n\r\nТело\r\n",
            "--b\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=\"отчёт.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn related_cid_image_referenced_by_html_has_no_regular_attachments() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"r\"\r\n\r\n",
            "--r\r\nContent-Type: text/html\r\n\r\n",
            "<p><img src=\"CID:logo@x\"></p>\r\n",
            "--r\r\nContent-Type: image/png\r\n",
            "Content-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--r--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert!(parsed.attachments[0].is_inline);
        assert!(!parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn cid_image_not_referenced_by_html_is_saveable_attachment() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/html\r\n\r\n<p>Без картинки</p>\r\n",
            "--b\r\nContent-Type: image/png\r\nContent-Disposition: inline\r\n",
            "Content-ID: <lost@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert!(!parsed.attachments[0].is_inline);
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn inline_part_without_cid_is_regular_attachment() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain\r\n\r\nТело\r\n",
            "--b\r\nContent-Type: image/jpeg\r\n",
            "Content-Disposition: inline; filename=\"preview.jpg\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nBAUG\r\n--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert!(!parsed.attachments[0].is_inline);
        assert_eq!(parsed.attachments[0].filename, "preview.jpg");
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn rar_attachment_is_regular_and_saveable() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain\r\n\r\nАрхив внутри\r\n",
            "--b\r\nContent-Type: application/x-rar-compressed; name=\"data.rar\"\r\n",
            "Content-Disposition: attachment; filename=\"data.rar\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nUmFyIQ==\r\n--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "data.rar");
        assert_eq!(parsed.attachments[0].data, b"Rar!");
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn multiple_regular_attachments_all_reported() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/html\r\n\r\n<p><img src=\"cid:logo@x\"></p>\r\n",
            "--b\r\nContent-Type: image/png\r\nContent-Disposition: inline\r\n",
            "Content-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=\"a.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n",
            "--b\r\nContent-Type: application/x-rar-compressed\r\n",
            "Content-Disposition: attachment; filename=\"b.rar\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nBAUG\r\n--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 3);
        assert_eq!(
            parsed
                .attachments
                .iter()
                .filter(|a| is_regular_attachment(a.is_inline, a.content_id.as_deref()))
                .count(),
            2
        );
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn attachment_disposition_image_with_cid_referenced_by_html_stays_regular() {
        let raw = concat!(
            "From: a@example.com\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/html\r\n\r\n<p><img src=\"cid:photo@x\"></p>\r\n",
            "--b\r\nContent-Type: image/jpeg\r\n",
            "Content-Disposition: attachment; filename=\"photo.jpg\"\r\n",
            "Content-ID: <photo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nBAUG\r\n",
            "--b--\r\n",
        );
        let parsed = parse_message(raw.as_bytes()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert!(!parsed.attachments[0].is_inline);
        assert!(parsed.has_attachments());
        assert_consistent(&parsed);
    }

    #[test]
    fn malformed_and_incomplete_mime_does_not_break_attachment_consistency() {
        let truncated = concat!(
            "From: a@example.com\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=\"broken.pdf\"\r\n\r\n",
            "not-base64!!!\r\n",
        );
        if let Ok(parsed) = parse_message(truncated.as_bytes()) {
            assert_consistent(&parsed);
        }
        // Заведомо не MIME-данные: разбор не паникует, ошибка допустима.
        if let Ok(parsed) = parse_message(b"\x00\x01\x02 not a message") {
            assert_consistent(&parsed);
        }
    }
}
