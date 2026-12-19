//! Черновик письма: локальная запись с необязательной серверной копией.

use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::message::Address;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyFormat {
    Text,
    Html,
}

impl BodyFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "html" => Self::Html,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub id: String,
    pub account_id: String,
    /// Стабильный RFC Message-ID, по которому серверная копия остаётся
    /// сопоставимой с локальной между синхронизациями.
    pub message_id: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    pub body_html: Option<String>,
    pub body_format: BodyFormat,
    /// Message-ID исходного письма для ответа (Reply/Reply All); `None` для обычного письма.
    pub in_reply_to: Option<String>,
    /// Цепочка References ответа (Message-ID); пусто для обычного письма и пересылки.
    pub references: Vec<String>,
    pub remote_uid: Option<i64>,
    pub remote_uid_validity: Option<i64>,
    pub remote_key: Option<String>,
    pub last_sync_at: Option<i64>,
    pub sync_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Draft {
    pub fn new(account_id: String, message_id: String, now: i64) -> Self {
        Self {
            id: uuid::Uuid::now_v7().to_string(),
            account_id,
            message_id,
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: String::new(),
            body: String::new(),
            body_html: None,
            body_format: BodyFormat::Text,
            in_reply_to: None,
            references: Vec::new(),
            remote_uid: None,
            remote_uid_validity: None,
            remote_key: None,
            last_sync_at: None,
            sync_error: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Вложение черновика: метаданные + ссылка на блоб в BlobStore.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub id: i64,
    pub draft_id: String,
    pub blob_sha256: String,
    /// Нормализованное безопасное имя файла (без пути и управляющих символов).
    pub file_name: String,
    /// MIME-тип, определённый на backend по содержимому и расширению.
    pub mime_type: String,
    /// Размер в байтах (совпадает с размером блоба).
    pub size: i64,
    pub created_at: i64,
}

/// Наполнение черновика из редактора; ID и аккаунт задаются отдельно.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftContent {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    pub body_html: Option<String>,
    pub body_format: BodyFormat,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

/// Проверяет и нормализует Message-ID для заголовков In-Reply-To/References:
/// только `<...@...>` без управляющих символов и пробелов (защита от header injection).
pub fn normalize_message_id(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.len() < 5 || trimmed.len() > 998 {
        return None;
    }
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if !inner.contains('@') {
        return None;
    }
    if inner
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Нормализует список Message-ID: отбрасывает пустые и повторы, сохраняя порядок.
pub fn normalize_references(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let Some(id) = normalize_message_id(value) else {
            continue;
        };
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&id)) {
            out.push(id);
        }
    }
    out
}

pub fn now_ts() -> i64 {
    Utc::now().timestamp()
}
