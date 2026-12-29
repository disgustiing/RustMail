//! Сервис отправки писем: backend-валидация, MIME, SMTP-отправка и
//! независимое сохранение копии в «Отправленные» через IMAP APPEND.
//!
//! Отправка никогда не повторяется автоматически: при неопределённом
//! результате (`DeliveryOutcome::Indeterminate`) возвращается отдельное
//! состояние, а решение о повторе принимает пользователь.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::adapters::smtp::build_mime;
use crate::adapters::sqlite::{AccountRepo, MailboxRepo};
use crate::domain::account::ImapSecurity;
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{ImapAppend, ImapCredentials, ImapEndpoint};
use crate::ports::mail::{
    DeliveryOutcome, MailRecipient, MailTransport, OutboundAttachment, OutboundEnvelope,
    OutboundMail, SmtpConfig, SmtpCredentials,
};
use crate::ports::secrets::SecretStore;
use crate::services::accounts::smtp_secret_ref;
use crate::services::sync::{AccountSyncSummary, SyncProgress, SyncService};

/// Максимум полезной нагрузки письма (тело + вложения в base64).
pub const MAX_MESSAGE_BYTES: usize = 35 * 1024 * 1024;

/// Ввод отправки. Адресаты — строки вида `user@example.com` (без имени).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingInput {
    pub account_id: String,
    pub from_email: String,
    pub from_name: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: Option<String>,
    pub html: Option<String>,
    /// Вложения заполняет только backend из черновика (frontend их не передаёт).
    #[serde(skip)]
    pub attachments: Vec<OutboundAttachment>,
    /// Message-ID исходного письма для ответа; проверяется на header injection.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// Цепочка References ответа; пусто для пересылки и обычного письма.
    #[serde(default)]
    pub references: Vec<String>,
    /// Локальный id письма-источника ответа: для Gmail по нему определяется
    /// `threadId`, чтобы ответ попал в существующую ветку.
    #[serde(default)]
    pub reply_to_message_id: Option<i64>,
    /// Локальный id пересылаемого письма: для Gmail из него берутся вложения.
    #[serde(default)]
    pub forward_message_id: Option<i64>,
}

/// Итог сохранения копии в «Отправленные»: отдельная ветка, не влияющая
/// на успех SMTP-отправки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SentCopy {
    Saved,
    Failed { reason: String },
    NoSentFolder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SendReport {
    Sent {
        message_id: String,
        copy: SentCopy,
    },
    /// SMTP мог принять письмо, подтверждение не получено.
    Indeterminate {
        message_id: String,
        detail: String,
    },
}

/// Чистая валидация адреса: ровно один `@`, без пробелов и управляющих
/// символов, непустые local и domain — защита от CRLF-инъекций.
pub fn valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.is_empty() || email.len() > 254 || email.chars().any(|c| c.is_control() || c == ' ') {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || email.matches('@').count() != 1 {
        return false;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return false;
    }
    email
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "@.-_+".contains(c))
}

/// Заголовки (тема, имена) не допускают CR/LF и управляющих символов.
pub fn valid_header_text(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() && c != '\t')
}

fn recipients(input: &[String], what: &str) -> CoreResult<Vec<MailRecipient>> {
    let mut out = Vec::with_capacity(input.len());
    for raw in input {
        let email = raw.trim();
        if !valid_email(email) {
            return Err(CoreError::Invalid(format!("некорректный адрес: {what}")));
        }
        out.push(MailRecipient {
            name: None,
            email: email.to_string(),
        });
    }
    Ok(out)
}

pub struct MailSendService {
    pub transport: Arc<dyn MailTransport>,
    pub secrets: Arc<dyn SecretStore>,
    pub accounts: AccountRepo,
    pub mailboxes: MailboxRepo,
    pub append: Arc<dyn ImapAppend>,
}

/// Измерение этапа в миллисекундах; логируется только число, без содержимого.
fn ms(start: Instant) -> u128 {
    start.elapsed().as_millis()
}

/// Полная backend-валидация содержимого письма (без проверки SMTP).
pub fn validate_content(input: &OutgoingInput) -> CoreResult<OutboundMail> {
    let from_email = input.from_email.trim().to_string();
    if !valid_email(&from_email) {
        return Err(CoreError::Invalid("некорректный адрес отправителя".into()));
    }
    if let Some(name) = &input.from_name {
        if !valid_header_text(name) {
            return Err(CoreError::Invalid("некорректное имя отправителя".into()));
        }
    }
    if !valid_header_text(&input.subject) {
        return Err(CoreError::Invalid("некорректная тема письма".into()));
    }
    let to = recipients(&input.to, "Кому")?;
    let cc = recipients(&input.cc, "Копия")?;
    let bcc = recipients(&input.bcc, "Скрытая копия")?;
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err(CoreError::Invalid("не указан ни один получатель".into()));
    }
    if input.text.is_none() && input.html.is_none() {
        return Err(CoreError::Invalid("письмо без содержимого".into()));
    }
    let sanitize_started = Instant::now();
    let html = input
        .html
        .as_deref()
        .map(|raw| crate::adapters::mime::sanitize_html(raw, false));
    let text = match (&input.text, &html) {
        (Some(text), _) => Some(text.clone()),
        (None, Some(html)) => Some(html2text::from_read(html.as_bytes(), 80).unwrap_or_default()),
        (None, None) => None,
    };
    tracing::debug!(
        target: "rustmail::perf",
        sanitize_html_ms = ms(sanitize_started) as u64,
        "очистка HTML и подготовка text/plain"
    );
    let html = match (input.html.is_some(), html) {
        (true, Some(sanitized)) => Some(sanitized),
        _ => None,
    };
    let in_reply_to = match &input.in_reply_to {
        Some(raw) => Some(
            crate::domain::draft::normalize_message_id(raw)
                .ok_or_else(|| CoreError::Invalid("некорректный заголовок In-Reply-To".into()))?,
        ),
        None => None,
    };
    if input.references.len() > 100 {
        return Err(CoreError::Invalid(
            "некорректный заголовок References".into(),
        ));
    }
    let mut references = Vec::with_capacity(input.references.len());
    for raw in &input.references {
        let id = crate::domain::draft::normalize_message_id(raw)
            .ok_or_else(|| CoreError::Invalid("некорректный заголовок References".into()))?;
        if !references
            .iter()
            .any(|x: &String| x.eq_ignore_ascii_case(&id))
        {
            references.push(id);
        }
    }
    Ok(OutboundMail {
        from_name: input.from_name.clone(),
        from_email,
        to,
        cc,
        bcc,
        subject: input.subject.clone(),
        text,
        html,
        attachments: input.attachments.clone(),
        message_id: String::new(),
        in_reply_to,
        references,
    })
}

impl MailSendService {
    /// SMTP-конфигурация и секрет аккаунта; всё отсутствующее — понятная ошибка.
    pub async fn smtp_setup(&self, account_id: &str) -> CoreResult<(SmtpConfig, SmtpCredentials)> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if matches!(
            crate::services::sync_backend::backend_for(&record),
            Ok(crate::services::sync_backend::SyncBackend::GmailRest)
        ) {
            return Err(CoreError::Unsupported(
                "отправка из Gmail не поддерживается текущим разрешением только на чтение",
            ));
        }
        record.require_password_auth()?;
        let host = record
            .smtp_host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .ok_or_else(|| CoreError::Invalid("SMTP-настройки аккаунта не заданы".into()))?;
        let port = record.smtp_port.map(|p| p as u16).unwrap_or(465);
        let security = match record.smtp_security.as_deref() {
            Some("tls") => ImapSecurity::Tls,
            Some("starttls") => ImapSecurity::StartTls,
            _ => {
                return Err(CoreError::Invalid(
                    "SMTP-настройки аккаунта не заданы".into(),
                ))
            }
        };
        let username = record
            .smtp_username
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| CoreError::Invalid("SMTP-настройки аккаунта не заданы".into()))?
            .to_string();
        let secret_ref = record
            .smtp_secret_ref
            .clone()
            .unwrap_or_else(|| smtp_secret_ref(account_id));
        let password = self
            .secrets
            .get(&secret_ref)?
            .filter(|p| !p.is_empty())
            .ok_or_else(|| CoreError::Invalid("пароль SMTP не задан".into()))?;
        Ok((
            SmtpConfig {
                host: host.to_string(),
                port,
                security,
                username: username.clone(),
            },
            SmtpCredentials { username, password },
        ))
    }

    /// Полная backend-валидация содержимого письма перед отправкой.
    pub async fn validate(&self, input: &OutgoingInput) -> CoreResult<OutboundMail> {
        // Существование аккаунта и наличие SMTP-настроек и секрета.
        let (_config, _credentials) = self.smtp_setup(&input.account_id).await?;
        validate_content(input)
    }

    /// Отправка. Результат SMTP и сохранение копии обрабатываются независимо.
    pub async fn send(&self, input: &OutgoingInput) -> CoreResult<SendReport> {
        let send_started = Instant::now();
        let validation_started = Instant::now();
        let base = self.validate(input).await?;
        let validation_ms = ms(validation_started);
        let message_id = new_message_id();
        let mail = OutboundMail {
            message_id: message_id.clone(),
            ..base
        };
        let (config, credentials) = self.smtp_setup(&input.account_id).await?;
        let mime_started = Instant::now();
        let (raw, envelope): (Vec<u8>, OutboundEnvelope) = build_mime(&mail)?;
        let mime_build_ms = ms(mime_started);
        if raw.len() > MAX_MESSAGE_BYTES {
            return Err(CoreError::Invalid("письмо слишком большое".into()));
        }
        let account_id = input.account_id.clone();
        let smtp_started = Instant::now();
        let outcome = self
            .transport
            .send(&config, &credentials, &envelope, &raw)
            .await;
        let smtp_total_ms = ms(smtp_started);
        match outcome {
            Ok(DeliveryOutcome::Delivered) => {
                let (copy, imap_append_ms) = self.save_sent_copy(&account_id, &raw).await;
                tracing::info!(
                    target: "rustmail::perf",
                    validation_ms = validation_ms as u64,
                    mime_build_ms = mime_build_ms as u64,
                    smtp_total_ms = smtp_total_ms as u64,
                    imap_append_ms = imap_append_ms as u64,
                    send_total_ms = ms(send_started) as u64,
                    "этапы отправки измерены"
                );
                Ok(SendReport::Sent { message_id, copy })
            }
            Ok(DeliveryOutcome::Indeterminate { detail }) => {
                tracing::info!(
                    target: "rustmail::perf",
                    validation_ms = validation_ms as u64,
                    mime_build_ms = mime_build_ms as u64,
                    smtp_total_ms = smtp_total_ms as u64,
                    send_total_ms = ms(send_started) as u64,
                    "этапы отправки измерены (результат неопределён)"
                );
                Ok(SendReport::Indeterminate { message_id, detail })
            }
            Err(err) => Err(err),
        }
    }

    /// APPEND отправленного письма в папку роли Sent. Ошибка не влияет
    /// на успех отправки и не предлагает повторную отправку.
    async fn save_sent_copy(&self, account_id: &str, raw: &[u8]) -> (SentCopy, u128) {
        let mailboxes = match self.mailboxes.list_by_account(account_id).await {
            Ok(m) => m,
            Err(err) => {
                return (
                    SentCopy::Failed {
                        reason: err.to_string(),
                    },
                    0,
                )
            }
        };
        let Some(sent) = mailboxes
            .iter()
            .find(|m| m.role == "sent")
            .map(|m| m.remote_key.clone())
        else {
            return (SentCopy::NoSentFolder, 0);
        };
        let record = match self.accounts.get(account_id).await {
            Ok(Some(r)) => r,
            _ => {
                return (
                    SentCopy::Failed {
                        reason: "аккаунт не найден".into(),
                    },
                    0,
                )
            }
        };
        let endpoint = match (
            record.imap_host.clone(),
            record.imap_port,
            record.imap_security.as_deref().and_then(|s| match s {
                "tls" => Some(ImapSecurity::Tls),
                "starttls" => Some(ImapSecurity::StartTls),
                _ => None,
            }),
        ) {
            (Some(host), Some(port), Some(security)) => match u16::try_from(port) {
                Ok(port) => ImapEndpoint {
                    host,
                    port,
                    security,
                },
                Err(_) => {
                    return (
                        SentCopy::Failed {
                            reason: "некорректный порт IMAP".into(),
                        },
                        0,
                    )
                }
            },
            _ => {
                return (
                    SentCopy::Failed {
                        reason: "не задан IMAP-сервер".into(),
                    },
                    0,
                )
            }
        };
        if let Err(err) = record.require_password_auth() {
            return (
                SentCopy::Failed {
                    reason: err.to_string(),
                },
                0,
            );
        }
        let secret_ref = match record.password_secret_ref() {
            Ok(secret_ref) => secret_ref,
            Err(err) => {
                return (
                    SentCopy::Failed {
                        reason: err.to_string(),
                    },
                    0,
                )
            }
        };
        let password = match self.secrets.get(secret_ref) {
            Ok(Some(p)) if !p.is_empty() => p,
            _ => {
                return (
                    SentCopy::Failed {
                        reason: "пароль IMAP не найден".into(),
                    },
                    0,
                )
            }
        };
        let credentials = ImapCredentials {
            username: record.username.clone(),
            password,
        };
        let append_started = Instant::now();
        let result = match self
            .append
            .append(&endpoint, &credentials, &sent, "\\Seen", raw)
            .await
        {
            Ok(_) => SentCopy::Saved,
            Err(err) => SentCopy::Failed {
                reason: err.to_string(),
            },
        };
        (result, ms(append_started))
    }
}

/// Локальное обновление аккаунта после подтверждённой отправки.
///
/// Синхронизация запускается только при `SendReport::Sent` с подтверждённой
/// копией в «Отправленные» (`SentCopy::Saved`). Она инкрементальная (курсоры
/// папок) и не повторяет SMTP: ошибка обновления возвращается как текст и не
/// меняет результат отправки.
pub async fn refresh_after_send(
    sync: &SyncService,
    account_id: &str,
    report: &SendReport,
    on_progress: impl FnMut(SyncProgress),
) -> Option<Result<AccountSyncSummary, String>> {
    match report {
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        } => Some(
            sync.sync_account(account_id, on_progress)
                .await
                .map_err(|err| {
                    tracing::warn!(
                        account_id,
                        error = %err,
                        "не удалось обновить локальное состояние после отправки"
                    );
                    err.to_string()
                }),
        ),
        _ => None,
    }
}

/// Message-ID для диагностики; не считается гарантией от дубликатов.
pub(crate) fn new_message_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("<{nanos:x}.{nanos:x}@rustmail.local>")
}
