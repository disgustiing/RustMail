//! Спайк 2.1: фикстура HTML-письма. Разметка живёт в Rust, а не в Svelte, чтобы
//! фронтенд получал её тем же путём, что и настоящие письма, — через IPC.
//!
//! Это временная команда: её удаляют вместе с экраном спайка, когда просмотрщик
//! писем Этапа 2 будет брать тело письма из базы.

use serde::Serialize;

use super::html::{frame_document, FRAME_CSP};
use super::CommandError;

#[derive(Debug, Serialize)]
pub struct LinkSpikeFixture {
    pub html: String,
    pub csp: String,
    /// Что именно проверяет разметка — для журнала на экране спайка.
    pub cases: Vec<String>,
}

#[tauri::command]
pub fn link_spike_fixture() -> Result<LinkSpikeFixture, CommandError> {
    Ok(LinkSpikeFixture {
        html: fixture_html(),
        csp: FRAME_CSP.to_string(),
        cases: vec![
            "обычный клик по http-ссылке".to_string(),
            "ссылка с target=\"_blank\"".to_string(),
            "средняя кнопка мыши (auxclick)".to_string(),
            "Enter на сфокусированной ссылке".to_string(),
            "javascript: в href".to_string(),
            "file: в href".to_string(),
            "mailto: в href".to_string(),
            "onclick в разметке письма".to_string(),
            "inline-скрипт письма".to_string(),
            "форма с action (навигация без клика)".to_string(),
        ],
    })
}

fn fixture_html() -> String {
    frame_document("Спайк 2.1", FIXTURE_BODY)
}

/// `<style>` перенесён в тело: `<head>` теперь принадлежит общему сборщику,
/// а случаи спайка остаются в разметке.
const FIXTURE_BODY: &str = r#"<style>
  body { margin: 0; padding: 20px 22px; font: 15px/1.55 "Segoe UI", sans-serif; color: #1c2126; }
  h1 { margin: 0 0 4px; font-size: 17px; }
  p { margin: 0 0 14px; color: #5a636d; font-size: 13px; }
  ul { margin: 0; padding-left: 18px; }
  li { margin: 0 0 9px; }
  a { color: #1f6feb; }
  .bad { color: #8a4b00; }
  form { margin-top: 16px; }
</style>
<h1>Письмо для спайка 2.1</h1>
<p>Разметка приходит из Rust. Клик по любой ссылке должен уйти в диалог подтверждения,
а не в сеть.</p>
<ul>
  <li><a data-case="plain" href="https://example.org/plain">Обычная https-ссылка</a></li>
  <li><a data-case="blank" href="https://example.org/blank" target="_blank">С target="_blank"</a></li>
  <li><a data-case="middle" href="https://example.org/middle">Ссылка для средней кнопки</a></li>
  <li><a data-case="keyboard" href="https://example.org/keyboard">Ссылка для Enter</a></li>
  <li><a data-case="javascript" class="bad" href="javascript:alert(1)">javascript: в href</a></li>
  <li><a data-case="file" class="bad" href="file:///C:/Windows/win.ini">file: в href</a></li>
  <li><a data-case="data" class="bad" href="data:text/html,<b>data</b>">data: в href</a></li>
  <li><a data-case="obfuscated" class="bad" href="java&#9;script:alert(1)">java&#9;script: в href</a></li>
  <li><a data-case="mailto" href="mailto:anna@example.org">mailto:</a></li>
  <li><a data-case="onclick" href="https://example.org/onclick" onclick="window.__spikeOnclickRan = true">С onclick в разметке</a></li>
</ul>
<form data-case="form" action="https://example.org/form-should-not-submit" method="get">
  <input name="query" value="форма из письма">
  <button type="submit">Отправить форму</button>
</form>
<script>window.__spikeScriptRan = true;</script>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_carries_every_case() {
        let fixture = link_spike_fixture().expect("фикстура собирается");
        for case in [
            "plain",
            "blank",
            "middle",
            "keyboard",
            "javascript",
            "file",
            "data",
            "obfuscated",
            "mailto",
            "onclick",
        ] {
            assert!(
                fixture.html.contains(&format!("data-case=\"{case}\"")),
                "в разметке нет случая {case}"
            );
        }
        assert!(fixture
            .html
            .contains("http-equiv=\"Content-Security-Policy\""));
    }

    #[test]
    fn fixture_csp_is_shared_constant() {
        let fixture = link_spike_fixture().expect("фикстура собирается");
        assert_eq!(fixture.csp, FRAME_CSP);
        assert!(fixture
            .html
            .contains(&format!("content=\"{}\"", fixture.csp)));
    }
}
