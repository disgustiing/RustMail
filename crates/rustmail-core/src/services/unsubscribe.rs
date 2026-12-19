//! Сервис безопасной отписки от рассылок (этап 6.7).
//!
//! Строит для письма план отписки из сохранённых нормализованных метаданных.
//! Решение всегда принимает пользователь:
//! - HTTPS: только показ ссылки, открытие — вручную после подтверждения;
//! - MAILTO: только подготовка письма-запроса, отправка — почтовым
//!   обработчиком после подтверждения;
//! - One-Click (RFC 8058): единственный автоматический исходящий запрос,
//!   выполняется только при подтверждённой поддержке, по HTTPS, без
//!   только по HTTPS и на публичный адрес; редирект обрабатывается
//!   ограниченно (один шаг 307/308 на тот же HTTPS-хост, см. `adapters::https`).

use crate::adapters::https::{self, OneClickError, RedirectInfo};
use crate::adapters::newsletter::{mailto_from_stored, MailtoTarget};
use crate::adapters::sqlite::messages::MessageRecord;
use crate::error::CoreResult;
use rustls::RootCertStore;
use serde::Serialize;

/// Подготовленный mailto-запрос для показа пользователю.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MailtoPlan {
    pub address: String,
    pub subject: String,
    pub body: String,
}

/// План отписки: какие сценарии доступны для письма.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnsubscribePlan {
    pub https_url: Option<String>,
    pub mailto: Option<MailtoPlan>,
    pub one_click: bool,
}

/// Результат One-Click отписки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OneClickOutcome {
    /// `ok` — сервер ответил 2xx; `failed` — отказ без отправки повторной попытки.
    pub status: String,
    pub code: String,
    pub http_status: Option<u16>,
    /// Безопасная диагностика редиректа: только статус, схема и домен.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<RedirectInfo>,
}

/// Разбирает сохранённый mailto-адрес отписки в план для подтверждения.
pub fn mailto_plan(stored_mailto: &str) -> Option<MailtoPlan> {
    let target: MailtoTarget = mailto_from_stored(stored_mailto)?;
    Some(MailtoPlan {
        address: target.address,
        subject: target.subject.unwrap_or_default(),
        body: target.body.unwrap_or_default(),
    })
}

/// Строит план отписки из метаданных письма.
pub fn plan(record: &MessageRecord) -> Option<UnsubscribePlan> {
    let meta = record.newsletter_meta();
    if !meta.is_newsletter {
        return None;
    }
    let mailto = meta.unsubscribe_mailto.as_deref().and_then(mailto_plan);
    let one_click = meta.one_click && meta.unsubscribe_https.is_some();
    Some(UnsubscribePlan {
        https_url: meta.unsubscribe_https,
        mailto,
        one_click,
    })
}

/// Выполняет RFC 8058 One-Click POST.
///
/// Секреты аккаунта не используются: запрос анонимный, без cookie и
/// авторизационных заголовков. URL и токены не логируются.
pub async fn run_one_click(
    https_url: &str,
    fetcher_roots: &RootCertStore,
) -> CoreResult<OneClickOutcome> {
    let roots = fetcher_roots.clone();
    let url = https_url.to_string();
    let result = tokio::task::spawn_blocking(move || {
        https::post_one_click_with_timeout(&url, &roots, https::ONE_CLICK_TIMEOUT)
    })
    .await
    .unwrap_or(Err(OneClickError::Io));
    match result {
        Ok(status) => Ok(OneClickOutcome {
            status: "ok".into(),
            code: "ok".into(),
            http_status: Some(status),
            redirect: None,
        }),
        Err(err) => Ok(one_click_outcome_from_error(err)),
    }
}

/// Отображает ошибку One-Click в результат для UI. Успехом (`ok`) считается
/// только подтверждённый 2xx-ответ сервера.
fn one_click_outcome_from_error(err: OneClickError) -> OneClickOutcome {
    // Наружу и в лог идут только коды, без URL и деталей запроса.
    let status = if err.is_uncertain() {
        "uncertain"
    } else {
        "failed"
    };
    let redirect = err.redirect_info();
    let http_status = match &err {
        OneClickError::HttpStatus(status) => Some(*status),
        _ => redirect.as_ref().map(|info| info.status),
    };
    OneClickOutcome {
        status: status.into(),
        code: err.code().into(),
        http_status,
        redirect,
    }
}

/// Корневое TLS-хранилище webpki для One-Click запросов.
pub fn tls_roots() -> RootCertStore {
    https::default_root_store()
}

/// Проверяет и возвращает нормализованный адрес для блокировки.
pub fn normalize_sender_email(email: &str) -> Option<String> {
    crate::adapters::newsletter::validate_email(email)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redirect(status: u16, scheme: Option<&str>, host: Option<&str>) -> RedirectInfo {
        RedirectInfo {
            status,
            scheme: scheme.map(str::to_string),
            host: host.map(str::to_string),
        }
    }

    #[test]
    fn redirect_is_failure_not_success() {
        let outcome = one_click_outcome_from_error(OneClickError::Redirected(redirect(
            302,
            Some("https"),
            Some("lists.example.com"),
        )));
        assert_eq!(outcome.status, "failed");
        assert_eq!(outcome.code, "redirected");
        assert_eq!(outcome.http_status, Some(302));
        assert_ne!(outcome.status, "ok");
        let info = outcome.redirect.unwrap();
        assert_eq!(info.scheme.as_deref(), Some("https"));
        assert_eq!(info.host.as_deref(), Some("lists.example.com"));
    }

    #[test]
    fn http_redirect_is_reported_as_insecure_failure() {
        let outcome = one_click_outcome_from_error(OneClickError::RedirectedInsecure(redirect(
            307,
            Some("http"),
            Some("lists.example.com"),
        )));
        assert_eq!(outcome.status, "failed");
        assert_eq!(outcome.code, "redirect_insecure");
        assert_eq!(outcome.http_status, Some(307));
        let info = outcome.redirect.unwrap();
        assert_eq!(info.scheme.as_deref(), Some("http"));
    }

    #[test]
    fn cross_domain_redirect_is_failure_and_never_ok() {
        let outcome = one_click_outcome_from_error(OneClickError::RedirectedCrossDomain(redirect(
            307,
            Some("https"),
            Some("other.example.net"),
        )));
        assert_eq!(outcome.status, "failed");
        assert_eq!(outcome.code, "redirect_cross_domain");
        assert_eq!(outcome.http_status, Some(307));
        assert_ne!(outcome.status, "ok");
    }

    #[test]
    fn http_error_status_is_failure_with_status() {
        let outcome = one_click_outcome_from_error(OneClickError::HttpStatus(403));
        assert_eq!(outcome.status, "failed");
        assert_eq!(outcome.code, "http_status");
        assert_eq!(outcome.http_status, Some(403));
        assert!(outcome.redirect.is_none());
    }

    #[test]
    fn timeout_is_uncertain_not_success() {
        let outcome = one_click_outcome_from_error(OneClickError::Timeout);
        assert_eq!(outcome.status, "uncertain");
        assert_ne!(outcome.status, "ok");
        assert!(outcome.http_status.is_none());
    }
}
