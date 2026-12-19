//! Порт исходящей почты: не зависит от конкретного транспорта (SMTP, Gmail API…).

use async_trait::async_trait;

use crate::domain::account::ImapSecurity;
use crate::error::CoreResult;

/// Вложение исходящего письма: метаданные, содержимое читает SMTP-слой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundAttachment {
    /// Нормализованное безопасное имя файла (backend, без пути).
    pub file_name: String,
    /// MIME-тип, определённый на backend.
    pub mime_type: String,
    /// Содержимое файла из BlobStore.
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// Только `Tls` (implicit TLS) или `StartTls`; открытый текст не поддерживается.
    pub security: ImapSecurity,
    pub username: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SmtpCredentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for SmtpCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpCredentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailRecipient {
    pub name: Option<String>,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMail {
    pub from_name: Option<String>,
    pub from_email: String,
    pub to: Vec<MailRecipient>,
    pub cc: Vec<MailRecipient>,
    pub bcc: Vec<MailRecipient>,
    pub subject: String,
    /// Текстовая версия; для HTML-письма — альтернатива в multipart/alternative.
    pub text: Option<String>,
    pub html: Option<String>,
    /// Файловые вложения (multipart/mixed); пусто — обычное письмо.
    pub attachments: Vec<OutboundAttachment>,
    pub message_id: String,
    /// Message-ID исходного письма для ответа (заголовок In-Reply-To).
    pub in_reply_to: Option<String>,
    /// Цепочка Message-ID для заголовка References; пусто — заголовок не ставится.
    pub references: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundEnvelope {
    pub from: String,
    /// Все получатели SMTP-конверта, включая BCC.
    pub recipients: Vec<String>,
}

/// `Delivered` — сервер ответил 250 после DATA; `Indeterminate` — соединение
/// оборвалось после начала передачи, письмо могло быть принято.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Delivered,
    Indeterminate { detail: String },
}

#[async_trait]
pub trait MailTransport: Send + Sync {
    async fn send(
        &self,
        config: &SmtpConfig,
        credentials: &SmtpCredentials,
        envelope: &OutboundEnvelope,
        raw: &[u8],
    ) -> CoreResult<DeliveryOutcome>;

    async fn verify(&self, config: &SmtpConfig, credentials: &SmtpCredentials) -> CoreResult<()>;
}
