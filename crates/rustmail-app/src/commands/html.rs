//! Сборка HTML-документа для `iframe`: единственное место, где письмо получает
//! `<head>` и CSP. Фронтенд разметку не собирает — он кладёт готовую строку в
//! `srcdoc`, поэтому политику нельзя забыть в одном из путей.
//!
//! Тело полученного письма санитизируется `ammonia` до вызова этой функции.
//! Тема письма приходит отдельно и экранируется здесь как текст HTML.

/// CSP внутри `srcdoc`. Политика приложения наследуется кадром, а эта её только
/// ужесточает: скрипты, формы и переходы верхнего уровня запрещены.
pub const FRAME_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; \
script-src 'none'; form-action 'none'; frame-src 'none'; base-uri 'none'";

fn escape_html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Полный документ для `iframe`: `title` экранируется как текст без разметки,
/// `body_html` — разметка письма, уже собранная в Rust. `<meta>` с CSP всегда
/// идёт до любого содержимого, иначе браузер не применит политику.
pub fn frame_document(title: &str, body_html: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="{csp}">
<title>{title}</title>
</head>
<body>
{body}
</body>
</html>"#,
        csp = FRAME_CSP,
        title = escape_html_text(title),
        body = body_html
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_keeps_ordinary_and_cyrillic_titles() {
        let ordinary = frame_document("Meeting notes", "<p>Body</p>");
        assert!(ordinary.contains("<title>Meeting notes</title>"));
        assert!(ordinary.contains("<p>Body</p>"));

        let cyrillic = frame_document("Проверка письма", "<p>Тело</p>");
        assert!(cyrillic.contains("<title>Проверка письма</title>"));
        assert!(cyrillic.contains("<p>Тело</p>"));
    }

    #[test]
    fn document_escapes_special_characters_in_title() {
        let html = frame_document("A & B <C> \"D\" 'E'", "<p>тело</p>");

        assert!(html.contains("<title>A &amp; B &lt;C&gt; &quot;D&quot; &#39;E&#39;</title>"));
        assert!(html.contains("<p>тело</p>"));
        assert_eq!(html.matches("<title>").count(), 1);
    }

    #[test]
    fn title_cannot_close_title_element_or_inject_markup() {
        let html = frame_document("</title><h1>Подмена</h1>", "<p>Тело письма</p>");

        assert!(html.contains("<title>&lt;/title&gt;&lt;h1&gt;Подмена&lt;/h1&gt;</title>"));
        assert!(!html.contains("<h1>Подмена</h1>"));
        assert_eq!(html.matches("</title>").count(), 1);
        assert_eq!(html.matches("<title>").count(), 1);
        assert!(html.contains("<body>\n<p>Тело письма</p>\n</body>"));
    }

    #[test]
    fn document_starts_with_doctype_and_carries_csp() {
        let html = frame_document("Проверка", "<p>тело</p>");

        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains(&format!(
            "http-equiv=\"Content-Security-Policy\" content=\"{FRAME_CSP}\""
        )));
        assert!(html.contains("<p>тело</p>"));
    }

    #[test]
    fn csp_allows_data_images_from_loaded_remote_or_cid() {
        let html = frame_document(
            "Письмо",
            "<p><img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"A\"></p>",
        );
        assert!(FRAME_CSP.contains("img-src data:"));
        assert!(html.contains("data:image/png;base64,iVBORw0KGgo="));
    }

    #[test]
    fn csp_meta_precedes_content_and_title() {
        let html = frame_document("Проверка", "<p>тело</p>");
        let csp = html
            .find("Content-Security-Policy")
            .expect("в документе есть CSP");
        let body = html.find("<body>").expect("в документе есть body");

        assert!(csp < body, "CSP должна стоять до тела документа");
    }

    #[test]
    fn csp_allows_no_scripts_and_no_forms() {
        assert!(FRAME_CSP.contains("script-src 'none'"));
        assert!(FRAME_CSP.contains("form-action 'none'"));
        assert!(FRAME_CSP.contains("base-uri 'none'"));
    }
}
