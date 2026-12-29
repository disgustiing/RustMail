//! SMTP-транспорт на lettre: implicit TLS и STARTTLS, обязательная проверка
//! сертификата, AUTH PLAIN/LOGIN. Незашифрованная авторизация невозможна.

use async_trait::async_trait;
use lettre::message::{header, Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::Error as SmtpError;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use crate::domain::account::ImapSecurity;
use crate::error::{CoreError, CoreResult};
use crate::ports::mail::{
    DeliveryOutcome, MailTransport, OutboundEnvelope, OutboundMail, SmtpConfig, SmtpCredentials,
};

fn build_transport(
    config: &SmtpConfig,
    creds: &SmtpCredentials,
) -> CoreResult<AsyncSmtpTransport<Tokio1Executor>> {
    let tls_params = TlsParameters::new(config.host.clone())
        .map_err(|_| CoreError::Tls("не удалось настроить TLS для SMTP".into()))?;
    let tls = match config.security {
        ImapSecurity::Tls => Tls::Wrapper(tls_params),
        ImapSecurity::StartTls => Tls::Required(tls_params),
    };
    Ok(
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(config.host.clone())
            .port(config.port)
            .tls(tls)
            .hello_name(ClientId::Domain("localhost".into()))
            .credentials(credentials(creds))
            .timeout(Some(std::time::Duration::from_secs(30)))
            .build(),
    )
}

fn credentials(creds: &SmtpCredentials) -> Credentials {
    Credentials::new(creds.username.clone(), creds.password.clone())
}

fn map_smtp_error(err: SmtpError) -> CoreError {
    if err.is_tls() {
        return CoreError::Tls("сервер не прошёл проверку TLS-сертификата".into());
    }
    if err.is_permanent() || err.is_transient() || err.is_response() {
        let code = err.status().map(|c| c.to_string()).unwrap_or_default();
        let text = format!("{err}");
        if code.starts_with('5')
            && (text.contains("535") || text.to_ascii_lowercase().contains("auth"))
        {
            return CoreError::Authentication(
                "сервер отклонил имя пользователя или пароль SMTP".into(),
            );
        }
        return CoreError::Protocol(format!("SMTP-сервер отклонил команду ({code})"));
    }
    CoreError::Connection(format!("ошибка SMTP-соединения: {}", err_kind_text(&err)))
}

fn err_kind_text(err: &SmtpError) -> String {
    if err.is_timeout() {
        "истекло время ожидания".into()
    } else if err.is_client() {
        "ошибка клиента SMTP".into()
    } else {
        "соединение прервано".into()
    }
}

fn require_connected(result: CoreResult<bool>) -> CoreResult<()> {
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(CoreError::Connection(
            "SMTP-сервер не подтвердил проверку соединения (NOOP)".into(),
        )),
        Err(err) => Err(err),
    }
}

/// Собирает RFC 5322 / MIME сообщение. Bcc не попадает в заголовки письма.
pub fn build_mime(mail: &OutboundMail) -> CoreResult<(Vec<u8>, OutboundEnvelope)> {
    build_mime_with(mail, false)
}

/// Вариант для Gmail API: у REST-отправки нет отдельного SMTP-конверта,
/// поэтому Bcc передаётся в заголовке raw (Gmail удаляет его при доставке).
pub fn build_gmail_mime(mail: &OutboundMail) -> CoreResult<Vec<u8>> {
    build_mime_with(mail, true).map(|(raw, _)| raw)
}

fn build_mime_with(mail: &OutboundMail, keep_bcc: bool) -> CoreResult<(Vec<u8>, OutboundEnvelope)> {
    let from = Mailbox::new(
        mail.from_name.clone(),
        mail.from_email
            .parse()
            .map_err(|_| CoreError::Invalid("некорректный адрес отправителя".into()))?,
    );
    let mut builder = lettre::Message::builder();
    if keep_bcc {
        builder = builder.keep_bcc();
    }
    let mut builder = builder
        .from(from)
        .subject(mail.subject.clone())
        .message_id(Some(mail.message_id.clone()))
        .date_now();
    // In-Reply-To и References — только проверенные `<...@...>` из модели,
    // переводы строк отсечены ещё при разборе (защита от header injection).
    if let Some(value) = &mail.in_reply_to {
        builder = builder.header(header::InReplyTo::from(value.clone()));
    }
    if !mail.references.is_empty() {
        builder = builder.header(header::References::from(mail.references.join(" ")));
    }
    for r in &mail.to {
        builder = builder.to(to_mailbox(r)?);
    }
    for r in &mail.cc {
        builder = builder.cc(to_mailbox(r)?);
    }
    for r in &mail.bcc {
        builder = builder.bcc(to_mailbox(r)?);
    }
    let message = match (&mail.html, &mail.text) {
        (Some(html), Some(text)) if mail.attachments.is_empty() => {
            let alt = MultiPart::alternative()
                .singlepart(SinglePart::plain(text.clone()))
                .singlepart(SinglePart::html(html.clone()));
            builder
                .multipart(alt)
                .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?
        }
        (Some(html), Some(text)) => {
            // Тело (multipart/alternative) — первая часть multipart/mixed;
            // каждое вложение — отдельная часть с Content-Disposition: attachment.
            // Имена файлов кодирует lettre (RFC 2047/2231, Unicode безопасен).
            let alt = MultiPart::alternative()
                .singlepart(SinglePart::plain(text.clone()))
                .singlepart(SinglePart::html(html.clone()));
            let mut mixed = MultiPart::mixed().multipart(alt);
            for attachment in &mail.attachments {
                let content_type = attachment
                    .mime_type
                    .parse::<header::ContentType>()
                    .map_err(|_| CoreError::Invalid("некорректный MIME-тип вложения".into()))?;
                mixed = mixed.singlepart(
                    Attachment::new(attachment.file_name.clone())
                        .body(attachment.content.clone(), content_type),
                );
            }
            builder
                .multipart(mixed)
                .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?
        }
        (Some(html), None) if mail.attachments.is_empty() => builder
            .header(header::ContentType::TEXT_HTML)
            .body(html.clone())
            .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?,
        (Some(html), None) => {
            let mut mixed = MultiPart::mixed().singlepart(
                SinglePart::builder()
                    .header(header::ContentType::TEXT_HTML)
                    .body(html.clone()),
            );
            for attachment in &mail.attachments {
                let content_type = attachment
                    .mime_type
                    .parse::<header::ContentType>()
                    .map_err(|_| CoreError::Invalid("некорректный MIME-тип вложения".into()))?;
                mixed = mixed.singlepart(
                    Attachment::new(attachment.file_name.clone())
                        .body(attachment.content.clone(), content_type),
                );
            }
            builder
                .multipart(mixed)
                .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?
        }
        (None, Some(text)) if mail.attachments.is_empty() => builder
            .header(header::ContentType::TEXT_PLAIN)
            .body(text.clone())
            .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?,
        (None, Some(text)) => {
            let mut mixed = MultiPart::mixed().singlepart(
                SinglePart::builder()
                    .header(header::ContentType::TEXT_PLAIN)
                    .body(text.clone()),
            );
            for attachment in &mail.attachments {
                let content_type = attachment
                    .mime_type
                    .parse::<header::ContentType>()
                    .map_err(|_| CoreError::Invalid("некорректный MIME-тип вложения".into()))?;
                mixed = mixed.singlepart(
                    Attachment::new(attachment.file_name.clone())
                        .body(attachment.content.clone(), content_type),
                );
            }
            builder
                .multipart(mixed)
                .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?
        }
        (None, None) if mail.attachments.is_empty() => builder
            .header(header::ContentType::TEXT_PLAIN)
            .body(String::new())
            .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?,
        (None, None) => {
            let mut mixed = MultiPart::mixed().singlepart(
                SinglePart::builder()
                    .header(header::ContentType::TEXT_PLAIN)
                    .body(String::new()),
            );
            for attachment in &mail.attachments {
                let content_type = attachment
                    .mime_type
                    .parse::<header::ContentType>()
                    .map_err(|_| CoreError::Invalid("некорректный MIME-тип вложения".into()))?;
                mixed = mixed.singlepart(
                    Attachment::new(attachment.file_name.clone())
                        .body(attachment.content.clone(), content_type),
                );
            }
            builder
                .multipart(mixed)
                .map_err(|_| CoreError::Invalid("не удалось сформировать письмо".into()))?
        }
    };
    let raw = message.formatted();
    if !keep_bcc
        && (raw.windows(23).any(|w| w.eq_ignore_ascii_case(b"\nbcc:")) || raw.starts_with(b"Bcc:"))
    {
        return Err(CoreError::Integrity(
            "BCC оказался в видимых заголовках письма".into(),
        ));
    }
    let mut recipients = Vec::new();
    for r in mail.to.iter().chain(mail.cc.iter()).chain(mail.bcc.iter()) {
        recipients.push(r.email.clone());
    }
    Ok((
        raw,
        OutboundEnvelope {
            from: mail.from_email.clone(),
            recipients,
        },
    ))
}

fn to_mailbox(r: &crate::ports::mail::MailRecipient) -> CoreResult<Mailbox> {
    let email = r
        .email
        .parse()
        .map_err(|_| CoreError::Invalid("некорректный адрес получателя".into()))?;
    Ok(Mailbox::new(r.name.clone(), email))
}

#[derive(Default)]
pub struct SmtpTransport;

#[async_trait]
impl MailTransport for SmtpTransport {
    async fn verify(&self, config: &SmtpConfig, creds: &SmtpCredentials) -> CoreResult<()> {
        let transport = build_transport(config, creds)?;
        require_connected(transport.test_connection().await.map_err(map_smtp_error))
    }

    async fn send(
        &self,
        config: &SmtpConfig,
        creds: &SmtpCredentials,
        envelope: &OutboundEnvelope,
        raw: &[u8],
    ) -> CoreResult<DeliveryOutcome> {
        let transport = build_transport(config, creds)?;
        // Проверка соединения и входа до передачи письма: её ошибка точно
        // означает, что письмо не отправлялось и повтор безопасен.
        let connect_started = std::time::Instant::now();
        require_connected(transport.test_connection().await.map_err(map_smtp_error))?;
        let smtp_connect_ms = connect_started.elapsed().as_millis() as u64;
        let from = envelope
            .from
            .parse()
            .map_err(|_| CoreError::Invalid("некорректный адрес отправителя".into()))?;
        let mut to = Vec::with_capacity(envelope.recipients.len());
        for r in &envelope.recipients {
            to.push(
                r.parse()
                    .map_err(|_| CoreError::Invalid("некорректный адрес получателя".into()))?,
            );
        }
        let env = lettre::address::Envelope::new(Some(from), to)
            .map_err(|_| CoreError::Invalid("нет получателей письма".into()))?;
        let send_started = std::time::Instant::now();
        let result = transport.send_raw(&env, raw).await;
        let smtp_send_ms = send_started.elapsed().as_millis() as u64;
        tracing::info!(
            target: "rustmail::perf",
            smtp_connect_ms,
            smtp_send_ms,
            "SMTP-этапы измерены (smtp_connect_ms включает TLS, EHLO и AUTH: lettre не разделяет их)"
        );
        match result {
            Ok(_) => Ok(DeliveryOutcome::Delivered),
            Err(err) if err.is_permanent() || err.is_transient() || err.is_response() => {
                Err(map_smtp_error(err))
            }
            Err(err) => Ok(DeliveryOutcome::Indeterminate {
                detail: format!(
                    "соединение прервано после начала передачи: {}",
                    err_kind_text(&err)
                ),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::require_connected;
    use crate::error::CoreError;

    #[test]
    fn smtp_noop_true_confirms_connection() {
        assert!(require_connected(Ok(true)).is_ok());
    }

    #[test]
    fn smtp_noop_false_is_not_success_or_auth_failure() {
        let error = require_connected(Ok(false)).expect_err("NOOP без подтверждения");
        assert!(matches!(error, CoreError::Connection(message) if message.contains("NOOP")));
    }

    #[test]
    fn smtp_noop_error_keeps_its_classification() {
        let error = require_connected(Err(CoreError::Tls("ошибка TLS".into())))
            .expect_err("ошибка TLS должна сохраниться");
        assert!(matches!(error, CoreError::Tls(_)));
        let error = require_connected(Err(CoreError::Authentication("ошибка входа".into())))
            .expect_err("ошибка входа должна сохраниться");
        assert!(matches!(error, CoreError::Authentication(_)));
    }
}
