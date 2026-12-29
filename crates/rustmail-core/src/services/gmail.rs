//! Gmail REST API: метки, полная синхронизация и инкрементальная History API
//! (docs/oauth-architecture.md §11).
//!
//! Синхронизация только читает Gmail (`gmail.readonly`), пишет в существующую
//! модель `mailboxes` / `messages` / `message_labels` и переиспользует разбор
//! MIME, BlobStore и TokenManager. Курсор — `historyId` из ответа Gmail API.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapters::files::BlobStore;
use crate::adapters::https::{self, FormPostError, RootCertStore, GMAIL_RESPONSE_LIMIT};
use crate::adapters::mime::{parse_message, NEWSLETTER_VERSION, SANITIZER_VERSION};
use crate::adapters::sqlite::{
    AccountRepo, MailboxRecord, MailboxRepo, MessageRepo, NewAttachment, NewMailbox, NewMessage,
    SyncState,
};
#[cfg(test)]
use crate::domain::account::{AuthKind, OAuthProvider};
use crate::domain::mailbox::MailboxRole;
use crate::domain::message::Flags;
use crate::domain::threading::thread_key;
use crate::error::{CoreError, CoreResult, GmailFailure, OAuthError};
use crate::services::oauth::provider::GOOGLE_API_BASE;
use crate::services::oauth::token_manager::{Resource, TokenManager};
use crate::services::oauth::OAuthBackend;
use crate::services::sync::{format_address, format_addresses, put_blob_published};

const GMAIL_TIMEOUT: Duration = Duration::from_secs(30);
const GMAIL_PAGE_SIZE: usize = 500;
const GMAIL_MAX_PAGES: usize = 200;

/// Метка Gmail после разбора ответа API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailLabel {
    pub id: String,
    pub name: String,
    pub system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GmailProfile {
    #[serde(rename = "emailAddress")]
    pub email_address: String,
    #[serde(rename = "historyId")]
    pub history_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailMessageRef {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailMessagePage {
    pub messages: Vec<GmailMessageRef>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailMessage {
    pub id: String,
    pub label_ids: Vec<String>,
    /// RFC 822 в base64url (формат `raw`).
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailMessageLabels {
    pub id: String,
    pub label_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GmailHistoryEvent {
    MessageAdded { id: String, label_ids: Vec<String> },
    LabelsAdded { id: String, label_ids: Vec<String> },
    LabelsRemoved { id: String, label_ids: Vec<String> },
    MessageDeleted { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailHistoryPage {
    pub history_id: Option<String>,
    pub events: Vec<GmailHistoryEvent>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GmailApiError {
    #[error("нужно разрешение на доступ к Gmail")]
    ScopeRequired,
    #[error("токен доступа отклонён")]
    Unauthorized,
    #[error("ресурс Gmail не найден")]
    NotFound,
    #[error("Gmail временно недоступен")]
    Unavailable,
    #[error("некорректный ответ Gmail")]
    Protocol,
    #[error("Gmail API выключен")]
    ApiDisabled,
    #[error("доступ запрещён политикой организации")]
    DomainPolicy,
    #[error("дневная квота Gmail API исчерпана")]
    DailyLimit,
    #[error("лимит запросов Gmail API превышен")]
    RateLimit,
    #[error("Google отказал в доступе к Gmail API")]
    AccessDenied,
}

#[async_trait]
pub trait GmailBackend: Send + Sync {
    async fn labels(&self, access_token: &str) -> Result<Vec<GmailLabel>, GmailApiError>;
    async fn profile(&self, access_token: &str) -> Result<GmailProfile, GmailApiError>;
    async fn list_messages(
        &self,
        access_token: &str,
        page_token: Option<&str>,
    ) -> Result<GmailMessagePage, GmailApiError>;
    async fn list_label_messages(
        &self,
        access_token: &str,
        label_id: &str,
        unread_only: bool,
        page_token: Option<&str>,
    ) -> Result<GmailMessagePage, GmailApiError>;
    async fn get_message(
        &self,
        access_token: &str,
        id: &str,
    ) -> Result<GmailMessage, GmailApiError>;
    async fn get_message_labels(
        &self,
        access_token: &str,
        id: &str,
    ) -> Result<GmailMessageLabels, GmailApiError>;
    async fn history(
        &self,
        access_token: &str,
        start_history_id: &str,
        page_token: Option<&str>,
    ) -> Result<GmailHistoryPage, GmailApiError>;
}

/// Реализация поверх HTTPS-адаптера RustMail (rustls, публичные IP, без
/// редиректов, ограничение размера ответа).
#[derive(Debug, Clone)]
pub struct GmailHttpBackend {
    roots: RootCertStore,
    timeout: Duration,
}

impl GmailHttpBackend {
    pub fn new(roots: RootCertStore) -> Self {
        Self {
            roots,
            timeout: GMAIL_TIMEOUT,
        }
    }

    async fn get_json(
        &self,
        access_token: &str,
        suffix: &str,
    ) -> Result<serde_json::Value, GmailApiError> {
        let stage = if suffix.starts_with("/profile") {
            "profile"
        } else if suffix.starts_with("/labels") {
            "labels"
        } else if suffix.starts_with("/history") {
            "history"
        } else {
            "messages"
        };
        let started = Instant::now();
        tracing::debug!(
            backend = "gmail_rest",
            stage,
            http_request_sent = false,
            "начат запрос Gmail API"
        );
        let url = format!("{GOOGLE_API_BASE}{suffix}");
        let token = access_token.to_string();
        let roots = self.roots.clone();
        let timeout = self.timeout;
        let response = tokio::task::spawn_blocking(move || {
            https::get_json_with_bearer_limit(&url, &token, &roots, timeout, GMAIL_RESPONSE_LIMIT)
        })
        .await
        .map_err(|_| GmailApiError::Unavailable)?
        .map_err(|err| match err {
            FormPostError::Timeout
            | FormPostError::Connect
            | FormPostError::Resolve
            | FormPostError::Io => GmailApiError::Unavailable,
            FormPostError::InvalidTarget
            | FormPostError::BlockedAddress
            | FormPostError::Protocol
            | FormPostError::ResponseTooLarge
            | FormPostError::Tls
            | FormPostError::Redirect(_) => GmailApiError::Protocol,
        });
        let response = match response {
            Ok(response) => response,
            Err(err) => {
                tracing::warn!(
                    backend = "gmail_rest",
                    stage,
                    error_code = gmail_error_code(&err),
                    duration_ms = started.elapsed().as_millis() as u64,
                    "ошибка HTTPS-запроса Gmail API"
                );
                return Err(err);
            }
        };
        let status = response.status;
        tracing::debug!(
            backend = "gmail_rest",
            stage,
            http_status = status,
            http_request_sent = true,
            duration_ms = started.elapsed().as_millis() as u64,
            "получен ответ Gmail API"
        );
        let body = response.body;
        if (200..300).contains(&status) {
            return serde_json::from_slice(&body).map_err(|_| {
                tracing::warn!(
                    backend = "gmail_rest",
                    stage,
                    http_status = status,
                    error_code = "invalid_json",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "некорректный JSON Gmail API"
                );
                GmailApiError::Protocol
            });
        }
        let details = parse_google_api_error(&body);
        let error = classify_gmail_status_details(status, &details);
        tracing::warn!(
            backend = "gmail_rest",
            stage,
            http_status = status,
            error_code = gmail_error_code(&error),
            google_error_code = ?details.code,
            google_reason = details.reason,
            google_message_hint = details.message_hint,
            google_error_json_valid = details.json_valid,
            duration_ms = started.elapsed().as_millis() as u64,
            "Gmail API отклонил запрос"
        );
        Err(error)
    }
}

#[cfg(test)]
fn classify_gmail_status(status: u16, body: &[u8]) -> GmailApiError {
    classify_gmail_status_details(status, &parse_google_api_error(body))
}

fn classify_gmail_status_details(status: u16, details: &GoogleApiErrorDetails) -> GmailApiError {
    match status {
        401 => GmailApiError::Unauthorized,
        403 => match details.reason {
            "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT" => {
                GmailApiError::ScopeRequired
            }
            "accessNotConfigured" | "SERVICE_DISABLED" | "API_DISABLED" => {
                GmailApiError::ApiDisabled
            }
            "domainPolicy" => GmailApiError::DomainPolicy,
            "dailyLimitExceeded" => GmailApiError::DailyLimit,
            "rateLimitExceeded" | "userRateLimitExceeded" => GmailApiError::RateLimit,
            _ => match details.message_hint {
                "insufficient_scope" => GmailApiError::ScopeRequired,
                "api_disabled" => GmailApiError::ApiDisabled,
                _ => GmailApiError::AccessDenied,
            },
        },
        404 => GmailApiError::NotFound,
        429 => GmailApiError::RateLimit,
        500 | 502 | 503 | 504 => GmailApiError::Unavailable,
        _ => GmailApiError::Protocol,
    }
}

#[derive(Debug)]
struct GoogleApiErrorDetails {
    code: Option<u16>,
    reason: &'static str,
    message_hint: &'static str,
    json_valid: bool,
}

fn parse_google_api_error(body: &[u8]) -> GoogleApiErrorDetails {
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else {
        return GoogleApiErrorDetails {
            code: None,
            reason: "unavailable",
            message_hint: "unavailable",
            json_valid: false,
        };
    };
    let Some(error) = json.get("error") else {
        return GoogleApiErrorDetails {
            code: None,
            reason: "missing",
            message_hint: "missing",
            json_valid: true,
        };
    };
    let code = error
        .get("code")
        .and_then(|value| value.as_u64())
        .and_then(|value| u16::try_from(value).ok());
    let raw_reason = error
        .get("errors")
        .and_then(|value| value.as_array())
        .and_then(|items| {
            items
                .iter()
                .find_map(|item| item.get("reason").and_then(|value| value.as_str()))
        })
        .or_else(|| {
            error
                .get("details")
                .and_then(|value| value.as_array())
                .and_then(|items| {
                    items
                        .iter()
                        .find_map(|item| item.get("reason").and_then(|value| value.as_str()))
                })
        })
        .or_else(|| error.get("status").and_then(|value| value.as_str()));
    let reason = match raw_reason {
        Some("insufficientPermissions") => "insufficientPermissions",
        Some("ACCESS_TOKEN_SCOPE_INSUFFICIENT") => "ACCESS_TOKEN_SCOPE_INSUFFICIENT",
        Some("accessNotConfigured") => "accessNotConfigured",
        Some("SERVICE_DISABLED") => "SERVICE_DISABLED",
        Some("API_DISABLED") => "API_DISABLED",
        Some("domainPolicy") => "domainPolicy",
        Some("dailyLimitExceeded") => "dailyLimitExceeded",
        Some("rateLimitExceeded") => "rateLimitExceeded",
        Some("userRateLimitExceeded") => "userRateLimitExceeded",
        Some(_) => "unrecognized",
        None => "missing",
    };
    let message = error
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let lower = message.to_ascii_lowercase();
    let message_hint = if lower.contains("insufficient authentication scopes") {
        "insufficient_scope"
    } else if lower.contains("gmail api")
        && (lower.contains("has not been used in project") || lower.contains("is disabled"))
    {
        "api_disabled"
    } else if message.is_empty() {
        "missing"
    } else {
        "other"
    };
    GoogleApiErrorDetails {
        code,
        reason,
        message_hint,
        json_valid: true,
    }
}

fn gmail_error_code(error: &GmailApiError) -> &'static str {
    match error {
        GmailApiError::ScopeRequired => "scope_required",
        GmailApiError::Unauthorized => "unauthorized",
        GmailApiError::NotFound => "not_found",
        GmailApiError::Unavailable => "unavailable",
        GmailApiError::Protocol => "protocol",
        GmailApiError::ApiDisabled => "api_disabled",
        GmailApiError::DomainPolicy => "domain_policy",
        GmailApiError::DailyLimit => "daily_limit",
        GmailApiError::RateLimit => "rate_limit",
        GmailApiError::AccessDenied => "access_denied",
    }
}

fn query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn page_query(page_token: Option<&str>) -> String {
    match page_token {
        Some(token) => format!("&pageToken={}", query_value(token)),
        None => String::new(),
    }
}

#[async_trait]
impl GmailBackend for GmailHttpBackend {
    async fn labels(&self, access_token: &str) -> Result<Vec<GmailLabel>, GmailApiError> {
        let json = self.get_json(access_token, "/labels").await?;
        parse_labels(&json)
    }

    async fn profile(&self, access_token: &str) -> Result<GmailProfile, GmailApiError> {
        let json = self.get_json(access_token, "/profile").await?;
        serde_json::from_value(json).map_err(|_| GmailApiError::Protocol)
    }

    async fn list_messages(
        &self,
        access_token: &str,
        page_token: Option<&str>,
    ) -> Result<GmailMessagePage, GmailApiError> {
        let suffix = format!(
            "/messages?maxResults={GMAIL_PAGE_SIZE}&includeSpamTrash=true{}",
            page_query(page_token)
        );
        let json = self.get_json(access_token, &suffix).await?;
        parse_message_page(&json)
    }

    async fn list_label_messages(
        &self,
        access_token: &str,
        label_id: &str,
        unread_only: bool,
        page_token: Option<&str>,
    ) -> Result<GmailMessagePage, GmailApiError> {
        let unread = if unread_only { "&labelIds=UNREAD" } else { "" };
        let suffix = format!(
            "/messages?maxResults={GMAIL_PAGE_SIZE}&includeSpamTrash=true&labelIds={}{unread}{}",
            query_value(label_id),
            page_query(page_token)
        );
        let json = self.get_json(access_token, &suffix).await?;
        parse_message_page(&json)
    }

    async fn get_message(
        &self,
        access_token: &str,
        id: &str,
    ) -> Result<GmailMessage, GmailApiError> {
        let suffix = format!(
            "/messages/{}?format=raw&fields=id,labelIds,raw",
            query_value(id)
        );
        let json = self.get_json(access_token, &suffix).await?;
        parse_gmail_message(&json)
    }

    async fn get_message_labels(
        &self,
        access_token: &str,
        id: &str,
    ) -> Result<GmailMessageLabels, GmailApiError> {
        let suffix = format!(
            "/messages/{}?format=minimal&fields=id,labelIds",
            query_value(id)
        );
        let json = self.get_json(access_token, &suffix).await?;
        Ok(GmailMessageLabels {
            id: json
                .get("id")
                .and_then(|value| value.as_str())
                .ok_or(GmailApiError::Protocol)?
                .to_string(),
            label_ids: string_array(json.get("labelIds"))?,
        })
    }

    async fn history(
        &self,
        access_token: &str,
        start_history_id: &str,
        page_token: Option<&str>,
    ) -> Result<GmailHistoryPage, GmailApiError> {
        let suffix = format!(
            "/history?startHistoryId={}&maxResults={GMAIL_PAGE_SIZE}{}",
            query_value(start_history_id),
            page_query(page_token)
        );
        let json = self.get_json(access_token, &suffix).await?;
        parse_history_page(&json)
    }
}

/// Ошибка записи Gmail. `Indeterminate` означает, что запрос мог дойти до
/// Google, но подтверждения нет: повторять неидемпотентную операцию нельзя.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GmailWriteError {
    #[error(transparent)]
    Api(GmailApiError),
    #[error("результат запроса к Gmail API неизвестен")]
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailDraftRef {
    pub id: String,
    pub message_id: Option<String>,
    /// Декодированное RFC 5322 сообщение (только если запрошено `format=raw`).
    pub raw: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GmailDraftList {
    pub draft_ids: Vec<String>,
    pub next_page_token: Option<String>,
}

/// Метаданные письма Gmail без содержимого (`format=minimal`): id, ветка и
/// полный набор меток, включая виртуальные `UNREAD`/`STARRED`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailMessageMeta {
    pub id: String,
    pub thread_id: Option<String>,
    pub label_ids: Vec<String>,
}

fn parse_message_meta(json: &serde_json::Value) -> Result<GmailMessageMeta, GmailWriteError> {
    let id = json
        .get("id")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or(GmailWriteError::Api(GmailApiError::Protocol))?;
    let thread_id = json
        .get("threadId")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let label_ids = json
        .get("labelIds")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(GmailMessageMeta {
        id,
        thread_id,
        label_ids,
    })
}

/// Write-операции Gmail REST API (`gmail.modify`).
#[async_trait]
pub trait GmailWriteBackend: Send + Sync {
    /// `users.messages.send`; возвращает id отправленного сообщения.
    /// `thread_id` передаётся для ответа в существующую ветку.
    async fn send_message(
        &self,
        access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<String, GmailWriteError>;
    /// `users.messages.get?format=minimal`: id, threadId и labelIds.
    async fn get_message_meta(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError>;
    /// `users.messages.modify`: идемпотентное добавление/снятие меток.
    async fn modify_message(
        &self,
        access_token: &str,
        message_id: &str,
        add_label_ids: &[String],
        remove_label_ids: &[String],
    ) -> Result<GmailMessageMeta, GmailWriteError>;
    /// `users.messages.trash`: перенос в корзину; возвращает актуальные метки.
    async fn trash_message(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError>;
    /// `users.messages.untrash`: снятие метки `TRASH`; возвращает метки.
    async fn untrash_message(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError>;
    /// `thread_id` нужен, чтобы ответный черновик попал в существующую ветку.
    async fn create_draft(
        &self,
        access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError>;
    async fn get_draft(
        &self,
        access_token: &str,
        draft_id: &str,
        with_raw: bool,
    ) -> Result<GmailDraftRef, GmailWriteError>;
    async fn update_draft(
        &self,
        access_token: &str,
        draft_id: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError>;
    async fn delete_draft(&self, access_token: &str, draft_id: &str)
        -> Result<(), GmailWriteError>;
    async fn list_drafts(
        &self,
        access_token: &str,
        query: Option<&str>,
        page_token: Option<&str>,
    ) -> Result<GmailDraftList, GmailWriteError>;
}

impl GmailHttpBackend {
    async fn write_json(
        &self,
        method: &str,
        suffix: &str,
        access_token: &str,
        body: Option<serde_json::Value>,
        stage: &str,
    ) -> Result<serde_json::Value, GmailWriteError> {
        let url = format!("{GOOGLE_API_BASE}{suffix}");
        let token = access_token.to_string();
        let roots = self.roots.clone();
        let timeout = self.timeout;
        let payload = body.map(|value| value.to_string().into_bytes());
        let method = method.to_string();
        let started = Instant::now();
        let response = tokio::task::spawn_blocking(move || {
            let body = payload.as_deref();
            let result: Result<https::FormPostResponse, FormPostError> =
                match (method.as_str(), body) {
                    ("POST", Some(body)) => https::post_json_with_bearer_limit(
                        &url,
                        &token,
                        body,
                        &roots,
                        timeout,
                        GMAIL_RESPONSE_LIMIT,
                    ),
                    ("PUT", Some(body)) => https::put_json_with_bearer_limit(
                        &url,
                        &token,
                        body,
                        &roots,
                        timeout,
                        GMAIL_RESPONSE_LIMIT,
                    ),
                    ("DELETE", _) => https::delete_with_bearer_limit(
                        &url,
                        &token,
                        &roots,
                        timeout,
                        GMAIL_RESPONSE_LIMIT,
                    ),
                    ("GET", _) => https::get_json_with_bearer_limit(
                        &url,
                        &token,
                        &roots,
                        timeout,
                        GMAIL_RESPONSE_LIMIT,
                    ),
                    _ => Err(FormPostError::InvalidTarget),
                };
            (method, result)
        })
        .await
        .map_err(|_| GmailWriteError::Indeterminate)?;
        let (method, result) = response;
        let response = match result {
            Ok(response) => response,
            Err(err) => {
                let indeterminate = matches!(
                    err,
                    FormPostError::Timeout
                        | FormPostError::Io
                        | FormPostError::Protocol
                        | FormPostError::ResponseTooLarge
                );
                tracing::warn!(
                    backend = "gmail_rest",
                    stage,
                    method = %method,
                    error_code = if indeterminate { "indeterminate" } else { "transport_error" },
                    duration_ms = started.elapsed().as_millis() as u64,
                    "ошибка HTTPS-запроса записи Gmail API"
                );
                return Err(if indeterminate {
                    GmailWriteError::Indeterminate
                } else {
                    GmailWriteError::Api(GmailApiError::Unavailable)
                });
            }
        };
        let status = response.status;
        tracing::debug!(
            backend = "gmail_rest",
            stage,
            method = %method,
            http_status = status,
            duration_ms = started.elapsed().as_millis() as u64,
            "ответ Gmail API на запись"
        );
        if (200..300).contains(&status) {
            if response.body.is_empty() {
                return Ok(serde_json::Value::Null);
            }
            return serde_json::from_slice(&response.body)
                .map_err(|_| GmailWriteError::Api(GmailApiError::Protocol));
        }
        let details = parse_google_api_error(&response.body);
        let error = classify_gmail_status_details(status, &details);
        tracing::warn!(
            backend = "gmail_rest",
            stage,
            method = %method,
            http_status = status,
            error_code = gmail_error_code(&error),
            google_error_code = ?details.code,
            google_reason = details.reason,
            duration_ms = started.elapsed().as_millis() as u64,
            "Gmail API отклонил запись"
        );
        Err(GmailWriteError::Api(error))
    }
}

fn draft_request_body(raw_base64url: &str, thread_id: Option<&str>) -> serde_json::Value {
    let mut message = serde_json::Map::new();
    message.insert("raw".into(), serde_json::json!(raw_base64url));
    if let Some(thread_id) = thread_id {
        message.insert("threadId".into(), serde_json::json!(thread_id));
    }
    serde_json::json!({ "message": message })
}

fn parse_draft_ref(json: &serde_json::Value) -> Result<GmailDraftRef, GmailWriteError> {
    let id = json
        .get("id")
        .and_then(|value| value.as_str())
        .ok_or(GmailWriteError::Api(GmailApiError::Protocol))?
        .to_string();
    let message = json.get("message");
    let message_id = message
        .and_then(|value| value.get("id"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let raw = match message
        .and_then(|value| value.get("raw"))
        .and_then(|v| v.as_str())
    {
        Some(encoded) => Some(
            decode_base64url(encoded).map_err(|_| GmailWriteError::Api(GmailApiError::Protocol))?,
        ),
        None => None,
    };
    Ok(GmailDraftRef {
        id,
        message_id,
        raw,
    })
}

#[async_trait]
impl GmailWriteBackend for GmailHttpBackend {
    async fn send_message(
        &self,
        access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<String, GmailWriteError> {
        let mut body = serde_json::json!({ "raw": raw_base64url });
        if let Some(thread_id) = thread_id {
            body["threadId"] = serde_json::Value::String(thread_id.to_string());
        }
        let json = self
            .write_json(
                "POST",
                "/messages/send",
                access_token,
                Some(body),
                "messages.send",
            )
            .await?;
        json.get("id")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .ok_or(GmailWriteError::Api(GmailApiError::Protocol))
    }

    async fn get_message_meta(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let suffix = format!("/messages/{}?format=minimal", query_value(message_id));
        let json = self
            .write_json("GET", &suffix, access_token, None, "messages.get")
            .await?;
        parse_message_meta(&json)
    }

    async fn modify_message(
        &self,
        access_token: &str,
        message_id: &str,
        add_label_ids: &[String],
        remove_label_ids: &[String],
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let suffix = format!("/messages/{}/modify", query_value(message_id));
        let json = self
            .write_json(
                "POST",
                &suffix,
                access_token,
                Some(serde_json::json!({
                    "addLabelIds": add_label_ids,
                    "removeLabelIds": remove_label_ids,
                })),
                "messages.modify",
            )
            .await?;
        parse_message_meta(&json)
    }

    async fn trash_message(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let suffix = format!("/messages/{}/trash", query_value(message_id));
        let json = self
            .write_json(
                "POST",
                &suffix,
                access_token,
                Some(serde_json::json!({})),
                "messages.trash",
            )
            .await?;
        parse_message_meta(&json)
    }

    async fn untrash_message(
        &self,
        access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let suffix = format!("/messages/{}/untrash", query_value(message_id));
        let json = self
            .write_json(
                "POST",
                &suffix,
                access_token,
                Some(serde_json::json!({})),
                "messages.untrash",
            )
            .await?;
        parse_message_meta(&json)
    }

    async fn create_draft(
        &self,
        access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let json = self
            .write_json(
                "POST",
                "/drafts",
                access_token,
                Some(draft_request_body(raw_base64url, thread_id)),
                "drafts.create",
            )
            .await?;
        parse_draft_ref(&json)
    }

    async fn get_draft(
        &self,
        access_token: &str,
        draft_id: &str,
        with_raw: bool,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let mut suffix = format!("/drafts/{}", query_value(draft_id));
        if with_raw {
            suffix.push_str("?format=raw");
        }
        let json = self
            .write_json("GET", &suffix, access_token, None, "drafts.get")
            .await?;
        parse_draft_ref(&json)
    }

    async fn update_draft(
        &self,
        access_token: &str,
        draft_id: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let suffix = format!("/drafts/{}", query_value(draft_id));
        let json = self
            .write_json(
                "PUT",
                &suffix,
                access_token,
                Some(draft_request_body(raw_base64url, thread_id)),
                "drafts.update",
            )
            .await?;
        parse_draft_ref(&json)
    }

    async fn delete_draft(
        &self,
        access_token: &str,
        draft_id: &str,
    ) -> Result<(), GmailWriteError> {
        let suffix = format!("/drafts/{}", query_value(draft_id));
        self.write_json("DELETE", &suffix, access_token, None, "drafts.delete")
            .await?;
        Ok(())
    }

    async fn list_drafts(
        &self,
        access_token: &str,
        query: Option<&str>,
        page_token: Option<&str>,
    ) -> Result<GmailDraftList, GmailWriteError> {
        let mut suffix = String::from("/drafts?maxResults=20");
        if let Some(query) = query {
            suffix.push_str(&format!("&q={}", query_value(query)));
        }
        suffix.push_str(&page_query(page_token));
        let json = self
            .write_json("GET", &suffix, access_token, None, "drafts.list")
            .await?;
        let mut draft_ids = Vec::new();
        if let Some(items) = json.get("drafts").and_then(|value| value.as_array()) {
            for item in items {
                if let Some(id) = item.get("id").and_then(|value| value.as_str()) {
                    draft_ids.push(id.to_string());
                }
            }
        }
        let next_page_token = json
            .get("nextPageToken")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        Ok(GmailDraftList {
            draft_ids,
            next_page_token,
        })
    }
}

fn parse_labels(json: &serde_json::Value) -> Result<Vec<GmailLabel>, GmailApiError> {
    let items = json
        .get("labels")
        .and_then(|v| v.as_array())
        .ok_or(GmailApiError::Protocol)?;
    let mut labels = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or(GmailApiError::Protocol)?;
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(id);
        let system = item.get("type").and_then(|v| v.as_str()) == Some("system");
        labels.push(GmailLabel {
            id: id.to_string(),
            name: name.to_string(),
            system,
        });
    }
    Ok(labels)
}

fn parse_message_page(json: &serde_json::Value) -> Result<GmailMessagePage, GmailApiError> {
    let next_page_token = json
        .get("nextPageToken")
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or(GmailApiError::Protocol)
        })
        .transpose()?;
    if json.get("messages").is_none()
        && (next_page_token.is_some()
            || json.get("resultSizeEstimate").and_then(|v| v.as_u64()) != Some(0))
    {
        return Err(GmailApiError::Protocol);
    }
    let messages = json
        .get("messages")
        .map(|v| v.as_array().ok_or(GmailApiError::Protocol))
        .transpose()?
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| GmailMessageRef { id: id.to_string() })
                        .ok_or(GmailApiError::Protocol)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(GmailMessagePage {
        messages,
        next_page_token,
    })
}

fn parse_gmail_message(json: &serde_json::Value) -> Result<GmailMessage, GmailApiError> {
    let id = json
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or(GmailApiError::Protocol)?
        .to_string();
    let label_ids = json
        .get("labelIds")
        .map(|v| v.as_array().ok_or(GmailApiError::Protocol))
        .transpose()?
        .map(|items| {
            items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or(GmailApiError::Protocol)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let raw = json
        .get("raw")
        .and_then(|v| v.as_str())
        .ok_or(GmailApiError::Protocol)?
        .to_string();
    Ok(GmailMessage { id, label_ids, raw })
}

fn parse_history_page(json: &serde_json::Value) -> Result<GmailHistoryPage, GmailApiError> {
    let history_id = Some(parse_history_id(json).ok_or(GmailApiError::Protocol)?);
    let next_page_token = json
        .get("nextPageToken")
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or(GmailApiError::Protocol)
        })
        .transpose()?;
    let mut events = Vec::new();
    if let Some(records) = json
        .get("history")
        .map(|v| v.as_array().ok_or(GmailApiError::Protocol))
        .transpose()?
    {
        for record in records {
            for item in array_field(record, "messagesAdded")? {
                let id = item
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .ok_or(GmailApiError::Protocol)?;
                let label_ids = string_array(item.get("message").and_then(|m| m.get("labelIds")))?;
                events.push(GmailHistoryEvent::MessageAdded {
                    id: id.to_string(),
                    label_ids,
                });
            }
            for item in array_field(record, "labelsAdded")? {
                let id = item
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .ok_or(GmailApiError::Protocol)?;
                events.push(GmailHistoryEvent::LabelsAdded {
                    id: id.to_string(),
                    label_ids: string_array(item.get("labelIds"))?,
                });
            }
            for item in array_field(record, "labelsRemoved")? {
                let id = item
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .ok_or(GmailApiError::Protocol)?;
                events.push(GmailHistoryEvent::LabelsRemoved {
                    id: id.to_string(),
                    label_ids: string_array(item.get("labelIds"))?,
                });
            }
            for item in array_field(record, "messagesDeleted")? {
                let id = item
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .ok_or(GmailApiError::Protocol)?;
                events.push(GmailHistoryEvent::MessageDeleted { id: id.to_string() });
            }
        }
    }
    Ok(GmailHistoryPage {
        history_id,
        events,
        next_page_token,
    })
}

fn array_field<'a>(
    value: &'a serde_json::Value,
    key: &str,
) -> Result<&'a [serde_json::Value], GmailApiError> {
    value
        .get(key)
        .map(|v| {
            v.as_array()
                .map(Vec::as_slice)
                .ok_or(GmailApiError::Protocol)
        })
        .transpose()
        .map(|items| items.unwrap_or(&[]))
}

fn string_array(value: Option<&serde_json::Value>) -> Result<Vec<String>, GmailApiError> {
    value
        .map(|v| v.as_array().ok_or(GmailApiError::Protocol))
        .transpose()?
        .map(|items| {
            items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or(GmailApiError::Protocol)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map(|items| items.unwrap_or_default())
}

/// Gmail `historyId` из строки JSON или числа.
pub fn parse_history_id(value: &serde_json::Value) -> Option<String> {
    match value.get("historyId")? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub fn decode_base64url(input: &str) -> CoreResult<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' | b'\r' | b'\n' => continue,
            _ => return Err(CoreError::Protocol("некорректные данные base64url".into())),
        };
        buf = (buf << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Виртуальные метки-атрибуты Gmail, которые не являются папками.
fn is_virtual_label(id: &str) -> bool {
    matches!(id, "UNREAD" | "STARRED" | "IMPORTANT" | "CHAT")
}

pub fn label_role(label: &GmailLabel) -> MailboxRole {
    match label.id.as_str() {
        "INBOX" => MailboxRole::Inbox,
        "SENT" => MailboxRole::Sent,
        "DRAFT" => MailboxRole::Drafts,
        "TRASH" => MailboxRole::Trash,
        "SPAM" => MailboxRole::Spam,
        _ => MailboxRole::Custom,
    }
}

fn flags_from_labels(label_ids: &[String]) -> Flags {
    let mut flags = Flags::empty();
    if !label_ids.iter().any(|id| id == "UNREAD") {
        flags |= Flags::SEEN;
    }
    if label_ids.iter().any(|id| id == "STARRED") {
        flags |= Flags::FLAGGED;
    }
    if label_ids.iter().any(|id| id == "DRAFT") {
        flags |= Flags::DRAFT;
    }
    flags
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailSyncSummary {
    pub account_id: String,
    pub mode: String,
    pub labels: usize,
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub history_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GmailFolderSyncSummary {
    pub mailbox_id: i64,
    pub fetched: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub flags_updated: usize,
    pub total_count: i64,
    pub unread_count: i64,
}

/// Источник access token для Gmail API (в приложении — `TokenManager`).
#[async_trait]
pub trait GmailTokens: Send + Sync {
    async fn access_token(&self, account_id: &str) -> CoreResult<String>;
    fn clear_account(&self, account_id: &str);
}

#[async_trait]
impl<B: OAuthBackend + 'static> GmailTokens for TokenManager<B> {
    async fn access_token(&self, account_id: &str) -> CoreResult<String> {
        TokenManager::access_token(self, account_id, Resource::Gmail).await
    }

    fn clear_account(&self, account_id: &str) {
        TokenManager::clear_account(self, account_id);
    }
}

pub struct GmailService {
    backend: Arc<dyn GmailBackend>,
    tokens: Arc<dyn GmailTokens>,
    accounts: AccountRepo,
    mailboxes: MailboxRepo,
    messages: MessageRepo,
    blobs: BlobStore,
}

impl GmailService {
    pub fn new(
        backend: Arc<dyn GmailBackend>,
        tokens: Arc<dyn GmailTokens>,
        accounts: AccountRepo,
        mailboxes: MailboxRepo,
        messages: MessageRepo,
        blobs: BlobStore,
    ) -> Self {
        Self {
            backend,
            tokens,
            accounts,
            mailboxes,
            messages,
            blobs,
        }
    }

    async fn google_account(
        &self,
        account_id: &str,
    ) -> CoreResult<crate::adapters::sqlite::AccountRecord> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if !matches!(
            crate::services::sync_backend::backend_for(&record),
            Ok(crate::services::sync_backend::SyncBackend::GmailRest)
        ) {
            return Err(CoreError::Unsupported(
                "синхронизация Gmail доступна только Gmail OAuth-аккаунту",
            ));
        }
        Ok(record)
    }

    fn map_api_error(&self, account_id: &str, err: GmailApiError) -> CoreError {
        match err {
            GmailApiError::ScopeRequired => CoreError::OAuth(OAuthError::GmailScopeRequired),
            GmailApiError::Unauthorized => {
                self.tokens.clear_account(account_id);
                CoreError::OAuth(OAuthError::ReauthRequired)
            }
            GmailApiError::NotFound => CoreError::NotFound("ресурс Gmail не найден".into()),
            GmailApiError::Unavailable => CoreError::GmailApi(GmailFailure::Unavailable),
            GmailApiError::Protocol => CoreError::Protocol("некорректный ответ Gmail API".into()),
            GmailApiError::ApiDisabled => CoreError::GmailApi(GmailFailure::ApiDisabled),
            GmailApiError::DomainPolicy => CoreError::GmailApi(GmailFailure::DomainPolicy),
            GmailApiError::DailyLimit => CoreError::GmailApi(GmailFailure::DailyLimit),
            GmailApiError::RateLimit => CoreError::GmailApi(GmailFailure::RateLimit),
            GmailApiError::AccessDenied => CoreError::GmailApi(GmailFailure::AccessDenied),
        }
    }

    async fn access_token(&self, account_id: &str) -> CoreResult<String> {
        self.tokens.access_token(account_id).await
    }

    /// Обновляет список меток Gmail в локальных папках.
    pub async fn refresh_labels(&self, account_id: &str) -> CoreResult<Vec<MailboxRecord>> {
        self.google_account(account_id).await?;
        let token = self.access_token(account_id).await?;
        let labels = self
            .backend
            .labels(&token)
            .await
            .map_err(|err| self.map_api_error(account_id, err))?;
        self.store_labels(account_id, &labels).await
    }

    async fn store_labels(
        &self,
        account_id: &str,
        labels: &[GmailLabel],
    ) -> CoreResult<Vec<MailboxRecord>> {
        if labels.is_empty() || labels.iter().all(|label| is_virtual_label(&label.id)) {
            return Err(CoreError::Protocol("Gmail не вернул список папок".into()));
        }
        let mut keep = HashSet::new();
        for label in labels.iter().filter(|l| !is_virtual_label(&l.id)) {
            keep.insert(label.id.clone());
            self.mailboxes
                .upsert(&NewMailbox {
                    account_id: account_id.to_string(),
                    remote_key: label.id.clone(),
                    name: label.name.clone(),
                    role: label_role(label).as_str().to_string(),
                    delimiter: None,
                    uid_validity: None,
                    uid_next: None,
                    last_uid: None,
                    modseq: None,
                    flags_synced_modseq: None,
                    last_sync_at: None,
                    total_count: 0,
                    unread_count: 0,
                })
                .await?;
        }
        for existing in self.mailboxes.list_by_account(account_id).await? {
            if !keep.contains(&existing.remote_key) {
                self.mailboxes.delete(existing.id).await?;
            }
        }
        self.mailboxes.list_by_account(account_id).await
    }

    fn label_mailboxes(&self, mailboxes: &[MailboxRecord]) -> HashMap<String, i64> {
        mailboxes
            .iter()
            .map(|mailbox| (mailbox.remote_key.clone(), mailbox.id))
            .collect()
    }

    async fn list_label_ids(
        &self,
        token: &str,
        account_id: &str,
        label_id: &str,
        unread_only: bool,
    ) -> CoreResult<HashSet<String>> {
        let mut ids = HashSet::new();
        let mut page_token: Option<String> = None;
        let mut page_tokens = HashSet::new();
        for _ in 0..GMAIL_MAX_PAGES {
            let page = self
                .backend
                .list_label_messages(token, label_id, unread_only, page_token.as_deref())
                .await
                .map_err(|err| self.map_api_error(account_id, err))?;
            ids.extend(page.messages.into_iter().map(|message| message.id));
            match page.next_page_token {
                Some(next) if page_tokens.insert(next.clone()) => page_token = Some(next),
                Some(_) => return Err(CoreError::Protocol("повтор страницы метки Gmail".into())),
                None => return Ok(ids),
            }
        }
        Err(CoreError::Protocol(
            "слишком много страниц метки Gmail".into(),
        ))
    }

    /// Обновляет только одну метку. Второй список (пересечение с UNREAD)
    /// позволяет обновить прочтение без N запросов metadata для известных писем.
    /// Глобальный history cursor здесь не меняется.
    pub async fn sync_mailbox(
        &self,
        account_id: &str,
        mailbox_id: i64,
    ) -> CoreResult<GmailFolderSyncSummary> {
        let started = Instant::now();
        self.google_account(account_id).await?;
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .filter(|mailbox| mailbox.account_id == account_id)
            .ok_or_else(|| CoreError::NotFound("папка Gmail не найдена".into()))?;
        let token = self.access_token(account_id).await?;
        let remote = self
            .list_label_ids(&token, account_id, &mailbox.remote_key, false)
            .await?;
        let unread = self
            .list_label_ids(&token, account_id, &mailbox.remote_key, true)
            .await?;
        let mailboxes = self.mailboxes.list_by_account(account_id).await?;
        let by_label = self.label_mailboxes(&mailboxes);
        let mut added = 0;
        let mut updated = 0;
        let mut removed = 0;
        let mut flags_updated = 0;
        for id in &remote {
            if let Some(local) = self.messages.find_by_remote_id(account_id, id).await? {
                let present = self
                    .messages
                    .mailbox_ids_for_message(local.id)
                    .await?
                    .contains(&mailbox_id);
                if !present {
                    self.messages.add_label(local.id, mailbox_id).await?;
                }
                let seen_bit = i64::from(Flags::SEEN.bits());
                let flags = if unread.contains(id) {
                    local.flags & !seen_bit
                } else {
                    local.flags | seen_bit
                };
                if flags != local.flags {
                    self.messages.update_flags(local.id, flags).await?;
                    flags_updated += 1;
                }
                if !present || flags != local.flags {
                    updated += 1;
                }
            } else {
                let message = self
                    .backend
                    .get_message(&token, id)
                    .await
                    .map_err(|err| self.map_api_error(account_id, err))?;
                if message.id != id.as_str() {
                    return Err(CoreError::Protocol("несовпадение id письма Gmail".into()));
                }
                if self.store_message(account_id, &by_label, &message).await? {
                    added += 1;
                    if let Some(local) = self.messages.find_by_remote_id(account_id, id).await? {
                        let seen_bit = i64::from(Flags::SEEN.bits());
                        let flags = if unread.contains(id) {
                            local.flags & !seen_bit
                        } else {
                            local.flags | seen_bit
                        };
                        if flags != local.flags {
                            self.messages.update_flags(local.id, flags).await?;
                            flags_updated += 1;
                        }
                    }
                }
            }
        }
        for local in self.messages.list_all_by_mailbox(mailbox_id).await? {
            if local
                .remote_id
                .as_ref()
                .is_some_and(|id| !remote.contains(id))
                && self.messages.remove_label(local.id, mailbox_id).await?
            {
                removed += 1;
            }
        }
        self.update_label_counts(&mailboxes).await?;
        let (total_count, unread_count) = self.messages.count_by_mailbox(mailbox_id).await?;
        self.mailboxes
            .mark_gmail_list_synced(mailbox_id, chrono::Utc::now().timestamp())
            .await?;
        tracing::info!(backend = "gmail_rest", operation = "sync_mailbox", label_role = %mailbox.role,
            fetched = remote.len(), added, updated, removed, flags_updated,
            duration_ms = started.elapsed().as_millis() as u64, "метка Gmail синхронизирована");
        Ok(GmailFolderSyncSummary {
            mailbox_id,
            fetched: remote.len(),
            added,
            updated,
            removed,
            flags_updated,
            total_count,
            unread_count,
        })
    }

    /// Синхронизирует Gmail-аккаунт: History API при наличии курсора,
    /// иначе полная синхронизация. Курсор сдвигается только после успеха.
    pub async fn sync_account(&self, account_id: &str) -> CoreResult<GmailSyncSummary> {
        let started = Instant::now();
        let account = self.google_account(account_id).await?;
        tracing::debug!(
            backend = "gmail_rest",
            stage = "account",
            duration_ms = started.elapsed().as_millis() as u64,
            "аккаунт Gmail проверен"
        );
        let token_started = Instant::now();
        let token = self.access_token(account_id).await.inspect_err(|err| {
            tracing::warn!(
                backend = "gmail_rest",
                stage = "token",
                error_code = core_error_code(err),
                duration_ms = token_started.elapsed().as_millis() as u64,
                "не удалось получить токен Gmail"
            );
        })?;
        tracing::debug!(
            backend = "gmail_rest",
            stage = "token",
            duration_ms = token_started.elapsed().as_millis() as u64,
            "токен Gmail получен"
        );
        let profile = self.backend.profile(&token).await.map_err(|err| {
            tracing::warn!(
                backend = "gmail_rest",
                stage = "profile",
                error_code = gmail_error_code(&err),
                duration_ms = started.elapsed().as_millis() as u64,
                "ошибка профиля Gmail"
            );
            self.map_api_error(account_id, err)
        })?;
        let labels = self.backend.labels(&token).await.map_err(|err| {
            tracing::warn!(
                backend = "gmail_rest",
                stage = "labels",
                error_code = gmail_error_code(&err),
                duration_ms = started.elapsed().as_millis() as u64,
                "ошибка меток Gmail"
            );
            self.map_api_error(account_id, err)
        })?;
        let mailboxes = self.store_labels(account_id, &labels).await?;
        let by_label = self.label_mailboxes(&mailboxes);
        let prev_state = self.accounts.get_sync_state(account_id).await?;
        let now = chrono::Utc::now().timestamp();

        let mut mode = "full";
        let mut added = 0usize;
        let mut updated = 0usize;
        let mut deleted = 0usize;
        let mut cursor: Option<String> = None;
        let mut full_sync_at = prev_state
            .as_ref()
            .and_then(|state| state.gmail_full_sync_at);

        if let Some(start) = prev_state
            .as_ref()
            .and_then(|state| state.gmail_history_id.clone())
        {
            match self.history_events(&token, &start, account_id).await {
                Ok((events, latest)) => {
                    mode = "history";
                    for event in events {
                        let outcome = self
                            .apply_event(&token, account_id, &by_label, event)
                            .await?;
                        added += outcome.added;
                        updated += outcome.updated;
                        deleted += outcome.deleted;
                    }
                    cursor = latest.or(Some(profile.history_id.clone()));
                }
                Err(CoreError::NotFound(_)) => {
                    // Курсор старше хранимой истории Gmail — полная синхронизация.
                    mode = "full";
                }
                Err(err) => return Err(err),
            }
        }

        if mode == "full" {
            let outcome = self.full_sync(&token, account_id, &by_label).await?;
            added += outcome.added;
            updated += outcome.updated;
            cursor = Some(profile.history_id.clone());
            full_sync_at = Some(now);
        } else {
            // Старые полные синхронизации не включали Spam/Trash в messages.list.
            // Однократный обход этих меток восстанавливает письма без полной
            // повторной загрузки аккаунта и без миграции SQLite.
            for mailbox in mailboxes.iter().filter(|mailbox| {
                (mailbox.role == "spam"
                    || mailbox.role == "trash"
                    || mailbox.remote_key.starts_with("CATEGORY_"))
                    && mailbox.last_sync_at.is_none()
            }) {
                let summary = self.sync_mailbox(account_id, mailbox.id).await?;
                added += summary.added;
                updated += summary.updated + summary.removed;
            }
        }

        self.update_label_counts(&mailboxes).await?;
        if mode == "full" {
            for mailbox in &mailboxes {
                self.mailboxes
                    .mark_gmail_list_synced(mailbox.id, now)
                    .await?;
            }
        }
        let history_id = cursor.unwrap_or_else(|| profile.history_id.clone());
        self.accounts
            .update_sync_state(&SyncState {
                account_id: account_id.to_string(),
                gmail_history_id: Some(history_id.clone()),
                gmail_history_synced_at: Some(now),
                gmail_full_sync_at: full_sync_at,
            })
            .await?;
        let _ = account;
        Ok(GmailSyncSummary {
            account_id: account_id.to_string(),
            mode: mode.to_string(),
            labels: mailboxes.len(),
            added,
            updated,
            deleted,
            history_id,
        })
    }

    async fn history_events(
        &self,
        token: &str,
        start: &str,
        account_id: &str,
    ) -> CoreResult<(Vec<GmailHistoryEvent>, Option<String>)> {
        let mut events = Vec::new();
        let mut page_token: Option<String> = None;
        let mut page_tokens = HashSet::new();
        let mut latest: Option<String> = None;
        for _ in 0..GMAIL_MAX_PAGES {
            let page = self
                .backend
                .history(token, start, page_token.as_deref())
                .await
                .map_err(|err| self.map_api_error(account_id, err))?;
            events.extend(page.events);
            if page.history_id.is_some() {
                latest = page.history_id;
            }
            match page.next_page_token {
                Some(next) if page_tokens.insert(next.clone()) => page_token = Some(next),
                Some(_) => return Err(CoreError::Protocol("повтор страницы истории Gmail".into())),
                None => return Ok((events, latest)),
            }
        }
        Err(CoreError::Protocol(
            "слишком много страниц истории Gmail".into(),
        ))
    }

    async fn full_sync(
        &self,
        token: &str,
        account_id: &str,
        by_label: &HashMap<String, i64>,
    ) -> CoreResult<EventOutcome> {
        // Для большого числа уже известных писем списки по меткам дешевле,
        // чем отдельный messages.get(format=minimal) для каждого письма.
        let sample = self
            .messages
            .list_by_account(account_id, (by_label.len() + 3) as i64, 0)
            .await?;
        let use_label_lists = sample.len() > by_label.len() + 2;
        let mut label_sets: HashMap<String, HashSet<String>> = HashMap::new();
        if use_label_lists {
            let mut label_ids: Vec<String> = by_label.keys().cloned().collect();
            label_ids.extend(["UNREAD".to_string(), "STARRED".to_string()]);
            label_ids.sort();
            label_ids.dedup();
            for label_id in label_ids {
                let ids = self
                    .list_label_ids(token, account_id, &label_id, false)
                    .await?;
                label_sets.insert(label_id, ids);
            }
        }
        tracing::debug!(
            backend = "gmail_rest",
            operation = "full_sync",
            strategy = if use_label_lists {
                "label_lists"
            } else {
                "message_metadata"
            },
            label_lists = label_sets.len(),
            "выбран способ сверки меток Gmail"
        );
        let mut page_token: Option<String> = None;
        let mut page_tokens = HashSet::new();
        let mut seen = HashSet::new();
        let mut outcome = EventOutcome::default();
        for _ in 0..GMAIL_MAX_PAGES {
            let page = self
                .backend
                .list_messages(token, page_token.as_deref())
                .await
                .map_err(|err| self.map_api_error(account_id, err))?;
            for message_ref in page.messages {
                if !seen.insert(message_ref.id.clone()) {
                    continue;
                }
                if let Some(local) = self
                    .messages
                    .find_by_remote_id(account_id, &message_ref.id)
                    .await?
                {
                    let label_ids = if use_label_lists {
                        label_sets
                            .iter()
                            .filter(|(_, ids)| ids.contains(&message_ref.id))
                            .map(|(label_id, _)| label_id.clone())
                            .collect()
                    } else {
                        let remote = self
                            .backend
                            .get_message_labels(token, &message_ref.id)
                            .await
                            .map_err(|err| self.map_api_error(account_id, err))?;
                        if remote.id != message_ref.id {
                            return Err(CoreError::Protocol("несовпадение id письма Gmail".into()));
                        }
                        remote.label_ids
                    };
                    if self
                        .update_existing_message(&local, by_label, &label_ids)
                        .await?
                    {
                        outcome.updated += 1;
                    }
                    continue;
                }
                let message = self
                    .backend
                    .get_message(token, &message_ref.id)
                    .await
                    .map_err(|err| self.map_api_error(account_id, err))?;
                if message.id != message_ref.id {
                    return Err(CoreError::Protocol("несовпадение id письма Gmail".into()));
                }
                if self.store_message(account_id, by_label, &message).await? {
                    outcome.added += 1;
                }
            }
            match page.next_page_token {
                Some(next) if page_tokens.insert(next.clone()) => page_token = Some(next),
                Some(_) => return Err(CoreError::Protocol("повтор страницы списка Gmail".into())),
                None => {
                    let mut offset = 0;
                    loop {
                        let locals = self
                            .messages
                            .list_by_account(account_id, 500, offset)
                            .await?;
                        if locals.is_empty() {
                            break;
                        }
                        offset += locals.len() as i64;
                        for local in locals {
                            if local
                                .remote_id
                                .as_ref()
                                .is_some_and(|id| !seen.contains(id))
                                && !self
                                    .messages
                                    .mailbox_ids_for_message(local.id)
                                    .await?
                                    .is_empty()
                            {
                                self.messages.set_labels(local.id, &[]).await?;
                                outcome.updated += 1;
                            }
                        }
                    }
                    return Ok(outcome);
                }
            }
        }
        Err(CoreError::Protocol(
            "слишком много страниц списка писем Gmail".into(),
        ))
    }

    async fn update_existing_message(
        &self,
        local: &crate::adapters::sqlite::MessageRecord,
        by_label: &HashMap<String, i64>,
        label_ids: &[String],
    ) -> CoreResult<bool> {
        let mut desired: Vec<i64> = label_ids
            .iter()
            .filter_map(|id| by_label.get(id).copied())
            .collect();
        desired.sort_unstable();
        desired.dedup();
        let current = self.messages.mailbox_ids_for_message(local.id).await?;
        let mask = i64::from((Flags::SEEN | Flags::FLAGGED | Flags::DRAFT).bits());
        let flags = (local.flags & !mask) | i64::from(flags_from_labels(label_ids).bits());
        if current != desired {
            self.messages.set_labels(local.id, &desired).await?;
        }
        if local.flags != flags {
            self.messages.update_flags(local.id, flags).await?;
        }
        Ok(current != desired || local.flags != flags)
    }

    async fn apply_event(
        &self,
        token: &str,
        account_id: &str,
        by_label: &HashMap<String, i64>,
        event: GmailHistoryEvent,
    ) -> CoreResult<EventOutcome> {
        let mut outcome = EventOutcome::default();
        let id = match &event {
            GmailHistoryEvent::MessageAdded { id, .. }
            | GmailHistoryEvent::LabelsAdded { id, .. }
            | GmailHistoryEvent::LabelsRemoved { id, .. } => id.clone(),
            GmailHistoryEvent::MessageDeleted { id } => {
                if let Some(local) = self.messages.find_by_remote_id(account_id, id).await? {
                    if self.messages.delete(local.id).await? {
                        outcome.deleted += 1;
                    }
                }
                return Ok(outcome);
            }
        };
        if self
            .messages
            .find_by_remote_id(account_id, &id)
            .await?
            .is_none()
        {
            let message = self
                .backend
                .get_message(token, &id)
                .await
                .map_err(|err| self.map_api_error(account_id, err))?;
            if message.id != id {
                return Err(CoreError::Protocol("несовпадение id письма Gmail".into()));
            }
            if self.store_message(account_id, by_label, &message).await? {
                outcome.added += 1;
            }
            return Ok(outcome);
        }
        let Some(local) = self.messages.find_by_remote_id(account_id, &id).await? else {
            return Ok(outcome);
        };
        let mut labels = self.messages.mailbox_ids_for_message(local.id).await?;
        let mut flags = local.flags;
        let flag_mask = i64::from((Flags::SEEN | Flags::FLAGGED | Flags::DRAFT).bits());
        match event {
            GmailHistoryEvent::MessageAdded { label_ids, .. } => {
                flags = (flags & !flag_mask) | i64::from(flags_from_labels(&label_ids).bits());
                for label_id in &label_ids {
                    if let Some(mailbox_id) = by_label.get(label_id) {
                        if !labels.contains(mailbox_id) {
                            labels.push(*mailbox_id);
                        }
                    }
                }
            }
            GmailHistoryEvent::LabelsAdded { label_ids, .. } => {
                if label_ids.iter().any(|id| id == "UNREAD") {
                    flags &= !i64::from(Flags::SEEN.bits());
                }
                if label_ids.iter().any(|id| id == "STARRED") {
                    flags |= i64::from(Flags::FLAGGED.bits());
                }
                if label_ids.iter().any(|id| id == "DRAFT") {
                    flags |= i64::from(Flags::DRAFT.bits());
                }
                for label_id in &label_ids {
                    if let Some(mailbox_id) = by_label.get(label_id) {
                        if !labels.contains(mailbox_id) {
                            labels.push(*mailbox_id);
                        }
                    }
                }
            }
            GmailHistoryEvent::LabelsRemoved { label_ids, .. } => {
                if label_ids.iter().any(|id| id == "UNREAD") {
                    flags |= i64::from(Flags::SEEN.bits());
                }
                if label_ids.iter().any(|id| id == "STARRED") {
                    flags &= !i64::from(Flags::FLAGGED.bits());
                }
                if label_ids.iter().any(|id| id == "DRAFT") {
                    flags &= !i64::from(Flags::DRAFT.bits());
                }
                for label_id in &label_ids {
                    if let Some(mailbox_id) = by_label.get(label_id) {
                        labels.retain(|id| id != mailbox_id);
                    }
                }
            }
            GmailHistoryEvent::MessageDeleted { .. } => return Ok(outcome),
        }
        self.messages.set_labels(local.id, &labels).await?;
        if flags != local.flags {
            self.messages.update_flags(local.id, flags).await?;
        }
        outcome.updated += 1;
        Ok(outcome)
    }

    /// Сохраняет письмо Gmail (RFC 822 из `raw`) в существующую модель.
    async fn store_message(
        &self,
        account_id: &str,
        by_label: &HashMap<String, i64>,
        message: &GmailMessage,
    ) -> CoreResult<bool> {
        if self
            .messages
            .find_by_remote_id(account_id, &message.id)
            .await?
            .is_some()
        {
            return Ok(false);
        }
        let raw = Arc::new(decode_base64url(&message.raw)?);
        let raw_for_parse = Arc::clone(&raw);
        let mut parsed = tokio::task::spawn_blocking(move || parse_message(&raw_for_parse))
            .await
            .map_err(|_| CoreError::Storage("задача разбора MIME прервана".into()))?
            .map_err(|_| CoreError::Protocol("не удалось разобрать MIME письма Gmail".into()))?;
        let now = chrono::Utc::now().timestamp();
        let pool = self.messages.pool();
        let raw_blob = put_blob_published(&pool, &self.blobs, Arc::clone(&raw), now).await?;

        let mut attachments = Vec::with_capacity(parsed.attachments.len());
        for attachment in std::mem::take(&mut parsed.attachments) {
            let data = Arc::new(attachment.data.clone());
            let blob = put_blob_published(&pool, &self.blobs, data, now).await?;
            attachments.push(NewAttachment {
                part_path: attachment.part_path.clone(),
                filename: attachment.filename.clone(),
                mime: attachment.mime.clone(),
                size: attachment.data.len() as i64,
                content_id: attachment.content_id.clone(),
                is_inline: attachment.is_inline,
                blob_sha256: Some(blob.sha256),
            });
        }

        let flags = flags_from_labels(&message.label_ids);
        let new_message = NewMessage {
            account_id: account_id.to_string(),
            remote_uid: None,
            remote_id: Some(message.id.clone()),
            uid_validity: None,
            rfc_message_id: parsed.message_id.clone(),
            thread_key: thread_key(
                &parsed.references,
                parsed.in_reply_to.as_deref(),
                &parsed.subject,
            ),
            subject: parsed.subject.clone(),
            from_addr: format_address(&parsed.from),
            to_addr: format_addresses(&parsed.to),
            cc_addr: format_addresses(&parsed.cc),
            sent_at: parsed.date_ts.unwrap_or(now),
            size: raw.len() as i64,
            flags: flags.bits() as i64,
            has_attachments: !attachments.is_empty() || parsed.has_attachments(),
            has_remote_content: parsed.has_remote_content,
            snippet: parsed.snippet.clone(),
            blob_sha256: Some(raw_blob.sha256.clone()),
            sanitizer_version: SANITIZER_VERSION,
            newsletter: parsed.newsletter.clone(),
            newsletter_version: NEWSLETTER_VERSION,
            created_at: now,
        };
        let record = self
            .messages
            .create_with_blob(&new_message, Some(raw_blob.size as i64))
            .await?;
        self.messages
            .upsert_body(
                record.id,
                parsed.html_safe.as_deref(),
                Some(parsed.text_plain.as_str()),
            )
            .await?;
        if !attachments.is_empty() {
            self.messages
                .replace_attachments(record.id, &attachments)
                .await?;
        }
        let mut labels: Vec<i64> = message
            .label_ids
            .iter()
            .filter_map(|label_id| by_label.get(label_id).copied())
            .collect();
        labels.sort_unstable();
        labels.dedup();
        if !labels.is_empty() {
            self.messages.set_labels(record.id, &labels).await?;
        }
        Ok(true)
    }

    async fn update_label_counts(&self, mailboxes: &[MailboxRecord]) -> CoreResult<()> {
        for mailbox in mailboxes {
            let (total, unread) = self.messages.count_by_mailbox(mailbox.id).await?;
            self.mailboxes
                .update_counts(mailbox.id, total, unread)
                .await?;
        }
        Ok(())
    }
}

fn core_error_code(err: &CoreError) -> &'static str {
    match err {
        CoreError::OAuth(oauth) => oauth.code(),
        CoreError::Protocol(_) => "protocol",
        CoreError::Invalid(_) => "invalid",
        CoreError::Unsupported(_) => "unsupported",
        CoreError::NotFound(_) => "not_found",
        _ => "internal",
    }
}

#[derive(Default)]
struct EventOutcome {
    added: usize,
    updated: usize,
    deleted: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use crate::adapters::sqlite::AccountRecord;
    use crate::db::open_and_migrate;
    use crate::domain::account::OAuthStatus;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        dir: PathBuf,
        pool: crate::db::SqlitePool,
        store: BlobStore,
    }

    impl Fixture {
        async fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rustmail-gmail-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let pool = open_and_migrate(&dir.join("rustmail.db")).await.unwrap();
            let store = BlobStore::open(dir.join("profile")).unwrap();
            Self { dir, pool, store }
        }

        async fn cleanup(self) {
            self.pool.close().await;
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    struct FakeTokens;
    #[async_trait]
    impl GmailTokens for FakeTokens {
        async fn access_token(&self, _account_id: &str) -> CoreResult<String> {
            Ok("test-token".into())
        }
        fn clear_account(&self, _account_id: &str) {}
    }

    struct RejectedTokens;
    #[async_trait]
    impl GmailTokens for RejectedTokens {
        async fn access_token(&self, _account_id: &str) -> CoreResult<String> {
            Err(CoreError::OAuth(OAuthError::ReauthRequired))
        }
        fn clear_account(&self, _account_id: &str) {}
    }

    #[derive(Default)]
    struct FakeGmail {
        labels: Vec<GmailLabel>,
        messages: HashMap<String, GmailMessage>,
        list_pages: HashMap<Option<String>, Result<GmailMessagePage, GmailApiError>>,
        label_pages:
            HashMap<(String, bool, Option<String>), Result<GmailMessagePage, GmailApiError>>,
        history_pages: Vec<Result<GmailHistoryPage, GmailApiError>>,
        profile_error: Option<GmailApiError>,
        labels_error: Option<GmailApiError>,
        raw_get_calls: AtomicUsize,
        metadata_get_calls: AtomicUsize,
        label_list_calls: AtomicUsize,
    }

    impl FakeGmail {
        fn labels_sync(&self, _token: &str) -> Result<Vec<GmailLabel>, GmailApiError> {
            if let Some(err) = &self.labels_error {
                return Err(err.clone());
            }
            Ok(self.labels.clone())
        }
        fn profile_sync(&self, _token: &str) -> Result<GmailProfile, GmailApiError> {
            if let Some(err) = &self.profile_error {
                return Err(err.clone());
            }
            Ok(GmailProfile {
                email_address: "user@example.com".into(),
                history_id: "500".into(),
            })
        }
        fn list_sync(&self, page_token: Option<&str>) -> Result<GmailMessagePage, GmailApiError> {
            if let Some(page) = self.list_pages.get(&page_token.map(str::to_string)) {
                return page.clone();
            }
            let mut ids: Vec<String> = self.messages.keys().cloned().collect();
            ids.sort();
            Ok(GmailMessagePage {
                messages: ids.into_iter().map(|id| GmailMessageRef { id }).collect(),
                next_page_token: None,
            })
        }
        fn list_label_sync(
            &self,
            label_id: &str,
            unread_only: bool,
            page_token: Option<&str>,
        ) -> Result<GmailMessagePage, GmailApiError> {
            self.label_list_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(page) = self.label_pages.get(&(
                label_id.to_string(),
                unread_only,
                page_token.map(str::to_string),
            )) {
                return page.clone();
            }
            let mut ids: Vec<String> = self
                .messages
                .values()
                .filter(|message| {
                    message.label_ids.iter().any(|id| id == label_id)
                        && (!unread_only || message.label_ids.iter().any(|id| id == "UNREAD"))
                })
                .map(|message| message.id.clone())
                .collect();
            ids.sort();
            Ok(GmailMessagePage {
                messages: ids.into_iter().map(|id| GmailMessageRef { id }).collect(),
                next_page_token: None,
            })
        }
        fn get_sync(&self, id: &str) -> Result<GmailMessage, GmailApiError> {
            self.raw_get_calls.fetch_add(1, Ordering::SeqCst);
            self.messages
                .get(id)
                .cloned()
                .ok_or(GmailApiError::NotFound)
        }
        fn metadata_sync(&self, id: &str) -> Result<GmailMessageLabels, GmailApiError> {
            self.metadata_get_calls.fetch_add(1, Ordering::SeqCst);
            let message = self.messages.get(id).ok_or(GmailApiError::NotFound)?;
            Ok(GmailMessageLabels {
                id: message.id.clone(),
                label_ids: message.label_ids.clone(),
            })
        }
        fn history_sync(
            &self,
            page_token: Option<&str>,
        ) -> Result<GmailHistoryPage, GmailApiError> {
            if page_token.is_some() {
                return Err(GmailApiError::Protocol);
            }
            match self.history_pages.first() {
                Some(Ok(page)) => Ok(page.clone()),
                Some(Err(err)) => Err(err.clone()),
                None => Ok(GmailHistoryPage {
                    history_id: Some("500".into()),
                    events: Vec::new(),
                    next_page_token: None,
                }),
            }
        }
    }

    #[async_trait]
    impl GmailBackend for FakeGmail {
        async fn labels(&self, token: &str) -> Result<Vec<GmailLabel>, GmailApiError> {
            self.labels_sync(token)
        }
        async fn profile(&self, token: &str) -> Result<GmailProfile, GmailApiError> {
            self.profile_sync(token)
        }
        async fn list_messages(
            &self,
            _token: &str,
            page_token: Option<&str>,
        ) -> Result<GmailMessagePage, GmailApiError> {
            self.list_sync(page_token)
        }
        async fn list_label_messages(
            &self,
            _token: &str,
            label_id: &str,
            unread_only: bool,
            page_token: Option<&str>,
        ) -> Result<GmailMessagePage, GmailApiError> {
            self.list_label_sync(label_id, unread_only, page_token)
        }
        async fn get_message(&self, _token: &str, id: &str) -> Result<GmailMessage, GmailApiError> {
            self.get_sync(id)
        }
        async fn get_message_labels(
            &self,
            _token: &str,
            id: &str,
        ) -> Result<GmailMessageLabels, GmailApiError> {
            self.metadata_sync(id)
        }
        async fn history(
            &self,
            _token: &str,
            _start: &str,
            page_token: Option<&str>,
        ) -> Result<GmailHistoryPage, GmailApiError> {
            self.history_sync(page_token)
        }
    }

    struct SharedGmail(Mutex<FakeGmail>);

    #[async_trait]
    impl GmailBackend for SharedGmail {
        async fn labels(&self, token: &str) -> Result<Vec<GmailLabel>, GmailApiError> {
            self.0.lock().unwrap().labels_sync(token)
        }
        async fn profile(&self, token: &str) -> Result<GmailProfile, GmailApiError> {
            self.0.lock().unwrap().profile_sync(token)
        }
        async fn list_messages(
            &self,
            _token: &str,
            page_token: Option<&str>,
        ) -> Result<GmailMessagePage, GmailApiError> {
            self.0.lock().unwrap().list_sync(page_token)
        }
        async fn list_label_messages(
            &self,
            _token: &str,
            label_id: &str,
            unread_only: bool,
            page_token: Option<&str>,
        ) -> Result<GmailMessagePage, GmailApiError> {
            self.0
                .lock()
                .unwrap()
                .list_label_sync(label_id, unread_only, page_token)
        }
        async fn get_message(&self, _token: &str, id: &str) -> Result<GmailMessage, GmailApiError> {
            self.0.lock().unwrap().get_sync(id)
        }
        async fn get_message_labels(
            &self,
            _token: &str,
            id: &str,
        ) -> Result<GmailMessageLabels, GmailApiError> {
            self.0.lock().unwrap().metadata_sync(id)
        }
        async fn history(
            &self,
            _token: &str,
            _start: &str,
            page_token: Option<&str>,
        ) -> Result<GmailHistoryPage, GmailApiError> {
            self.0.lock().unwrap().history_sync(page_token)
        }
    }

    fn b64url(data: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(n & 63) as usize] as char);
            }
        }
        out
    }

    fn raw_message(subject: &str) -> String {
        let raw = format!(
            "From: Alice <alice@example.com>\r\nTo: Me <me@example.com>\r\nSubject: {subject}\r\nMessage-ID: <{subject}@example.com>\r\nDate: Mon, 21 Dec 2026 10:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody text of {subject}\r\n"
        );
        b64url(raw.as_bytes())
    }

    fn oauth_account(id: &str) -> AccountRecord {
        AccountRecord {
            id: id.to_string(),
            email: format!("{id}@example.com"),
            display_name: Some("Gmail".into()),
            kind: "gmail".into(),
            auth_kind: AuthKind::Oauth2,
            username: format!("{id}@example.com"),
            secret_ref: String::new(),
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
            smtp_username: None,
            smtp_secret_ref: None,
            smtp_auth: None,
            gmail_history_id: None,
            gmail_history_synced_at: None,
            gmail_full_sync_at: None,
            server_saves_sent: None,
            sync_interval_s: 300,
            is_enabled: true,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
            oauth_provider: Some(OAuthProvider::Google),
            oauth_subject: Some(format!("sub-{id}")),
            oauth_secret_ref: Some(format!("rustmail-oauth:{id}:v1")),
            oauth_secret_version: Some(1),
            oauth_status: OAuthStatus::Active,
        }
    }

    fn labels() -> Vec<GmailLabel> {
        vec![
            GmailLabel {
                id: "INBOX".into(),
                name: "INBOX".into(),
                system: true,
            },
            GmailLabel {
                id: "UNREAD".into(),
                name: "UNREAD".into(),
                system: true,
            },
            GmailLabel {
                id: "STARRED".into(),
                name: "STARRED".into(),
                system: true,
            },
            GmailLabel {
                id: "Label_1".into(),
                name: "Работа".into(),
                system: false,
            },
            GmailLabel {
                id: "Label_2".into(),
                name: "Счета".into(),
                system: false,
            },
        ]
    }

    async fn build(
        fixture: &Fixture,
        fake: FakeGmail,
    ) -> (
        GmailService,
        AccountRepo,
        MessageRepo,
        MailboxRepo,
        Arc<SharedGmail>,
    ) {
        let accounts = AccountRepo::new(fixture.pool.clone());
        accounts.create(&oauth_account("g1")).await.unwrap();
        let mailboxes = MailboxRepo::new(fixture.pool.clone());
        let messages = MessageRepo::new(fixture.pool.clone());
        let shared = Arc::new(SharedGmail(Mutex::new(fake)));
        let service = GmailService::new(
            shared.clone(),
            Arc::new(FakeTokens),
            accounts.clone(),
            mailboxes.clone(),
            messages.clone(),
            fixture.store.clone(),
        );
        (service, accounts, messages, mailboxes, shared)
    }

    #[tokio::test]
    async fn real_account_records_route_to_gmail_and_idle_only_to_imap() {
        use crate::adapters::secrets::MemorySecretStore;
        use crate::services::idle_watcher::{IdleAccountSource, SqliteIdleAccountSource};
        use crate::services::sync_backend::{backend_for, SyncBackend};

        let fixture = Fixture::new("routing-idle").await;
        let accounts = AccountRepo::new(fixture.pool.clone());
        let gmail = oauth_account("gmail-route");
        accounts.create(&gmail).await.unwrap();
        let mut imap = oauth_account("imap-route");
        imap.kind = "imap".into();
        imap.auth_kind = AuthKind::Password;
        imap.oauth_provider = None;
        imap.oauth_subject = None;
        imap.oauth_secret_ref = None;
        imap.oauth_secret_version = None;
        imap.secret_ref = "test-password-ref".into();
        imap.imap_host = Some("imap.example.com".into());
        imap.imap_port = Some(993);
        imap.imap_security = Some("tls".into());
        accounts.create(&imap).await.unwrap();

        assert_eq!(
            backend_for(&accounts.get(&gmail.id).await.unwrap().unwrap()).unwrap(),
            SyncBackend::GmailRest
        );
        assert_eq!(
            backend_for(&accounts.get(&imap.id).await.unwrap().unwrap()).unwrap(),
            SyncBackend::Imap
        );
        let source = SqliteIdleAccountSource::new(
            accounts,
            MailboxRepo::new(fixture.pool.clone()),
            Arc::new(MemorySecretStore::new()),
        );
        assert_eq!(source.idle_account_ids().await.unwrap(), vec![imap.id]);
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn token_failure_stays_oauth_and_does_not_call_gmail_backend() {
        let fixture = Fixture::new("token-failure").await;
        let accounts = AccountRepo::new(fixture.pool.clone());
        accounts
            .create(&oauth_account("token-failure"))
            .await
            .unwrap();
        let service = GmailService::new(
            Arc::new(SharedGmail(Mutex::new(FakeGmail::default()))),
            Arc::new(RejectedTokens),
            accounts,
            MailboxRepo::new(fixture.pool.clone()),
            MessageRepo::new(fixture.pool.clone()),
            fixture.store.clone(),
        );
        assert!(matches!(
            service.sync_account("token-failure").await,
            Err(CoreError::OAuth(OAuthError::ReauthRequired))
        ));
        fixture.cleanup().await;
    }

    #[test]
    fn gmail_http_errors_have_distinct_categories() {
        assert_eq!(
            classify_gmail_status(401, b"{}"),
            GmailApiError::Unauthorized
        );
        assert_eq!(
            classify_gmail_status(
                403,
                br#"{"error":{"status":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}}"#
            ),
            GmailApiError::ScopeRequired
        );
        assert_eq!(classify_gmail_status(404, b"{}"), GmailApiError::NotFound);
        assert_eq!(classify_gmail_status(429, b"{}"), GmailApiError::RateLimit);
        assert_eq!(
            classify_gmail_status(503, b"{}"),
            GmailApiError::Unavailable
        );
        assert_eq!(classify_gmail_status(400, b"{}"), GmailApiError::Protocol);
        assert!(crate::services::background_sync::is_retryable(
            &CoreError::GmailApi(GmailFailure::RateLimit)
        ));
        assert!(crate::services::background_sync::is_retryable(
            &CoreError::GmailApi(GmailFailure::Unavailable)
        ));
        let cases: &[(&[u8], GmailApiError)] = &[
            (br#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","errors":[{"reason":"insufficientPermissions"}]}}"#, GmailApiError::ScopeRequired),
            (br#"{"error":{"code":403,"message":"Gmail API has not been used in project 123 before or it is disabled.","details":[{"reason":"SERVICE_DISABLED"}]}}"#, GmailApiError::ApiDisabled),
            (br#"{"error":{"code":403,"errors":[{"reason":"accessNotConfigured"}]}}"#, GmailApiError::ApiDisabled),
            (br#"{"error":{"code":403,"errors":[{"reason":"domainPolicy"}]}}"#, GmailApiError::DomainPolicy),
            (br#"{"error":{"code":403,"errors":[{"reason":"dailyLimitExceeded"}]}}"#, GmailApiError::DailyLimit),
            (br#"{"error":{"code":403,"errors":[{"reason":"userRateLimitExceeded"}]}}"#, GmailApiError::RateLimit),
            (br#"{"error":{"code":403,"message":"user@example.com","errors":[{"reason":"private@example.com"}]}}"#, GmailApiError::AccessDenied),
            (b"{broken", GmailApiError::AccessDenied),
        ];
        for (body, expected) in cases {
            assert_eq!(&classify_gmail_status(403, body), expected);
        }
        let details = parse_google_api_error(cases[6].0);
        assert_eq!(details.reason, "unrecognized");
        assert!(!format!("{details:?}").contains("example.com"));
        assert_eq!(parse_google_api_error(cases[1].0).code, Some(403));
    }

    #[test]
    fn malformed_and_incomplete_gmail_json_is_rejected() {
        assert!(serde_json::from_slice::<serde_json::Value>(b"{broken").is_err());
        assert_eq!(
            parse_labels(&serde_json::json!({})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_labels(&serde_json::json!({"labels":[{}]})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({"messages":[{}]})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({"messages":"bad"})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({"resultSizeEstimate":5})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({"messages":[],"nextPageToken":9})),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_message_page(&serde_json::json!({"resultSizeEstimate":0}))
                .unwrap()
                .messages
                .len(),
            0
        );
        assert_eq!(
            parse_gmail_message(&serde_json::json!({"id":"m1"})),
            Err(GmailApiError::Protocol)
        );
        assert!(
            serde_json::from_value::<GmailProfile>(serde_json::json!({"historyId":"1"})).is_err()
        );
        assert_eq!(
            parse_history_page(
                &serde_json::json!({"historyId":"1","history":[{"messagesAdded":[{}]}]})
            ),
            Err(GmailApiError::Protocol)
        );
        assert_eq!(
            parse_history_page(&serde_json::json!({"historyId":"1","history":"bad"})),
            Err(GmailApiError::Protocol)
        );
    }

    #[tokio::test]
    async fn full_sync_stores_labels_and_messages_and_sets_cursor() {
        let fixture = Fixture::new("full").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into(), "UNREAD".into(), "Label_1".into()],
                raw: raw_message("full-sync"),
            },
        );
        let (service, accounts, messages, mailboxes, _fake) = build(&fixture, fake).await;

        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.mode, "full");
        assert_eq!(summary.added, 1);
        assert_eq!(summary.labels, 3);
        assert_eq!(summary.history_id, "500");

        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let keys: HashSet<&str> = boxes.iter().map(|b| b.remote_key.as_str()).collect();
        assert_eq!(keys, HashSet::from(["INBOX", "Label_1", "Label_2"]));
        let inbox = boxes.iter().find(|b| b.remote_key == "INBOX").unwrap();
        assert_eq!(inbox.role, "inbox");
        assert_eq!(inbox.total_count, 1);
        assert_eq!(inbox.unread_count, 1);

        let stored = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.subject, "full-sync");
        assert_eq!(stored.flags & i64::from(Flags::SEEN.bits()), 0);
        let labels_of: Vec<i64> = boxes
            .iter()
            .filter(|b| b.remote_key == "INBOX" || b.remote_key == "Label_1")
            .map(|b| b.id)
            .collect();
        let mut actual = messages.mailbox_ids_for_message(stored.id).await.unwrap();
        actual.sort_unstable();
        let mut expected = labels_of;
        expected.sort_unstable();
        assert_eq!(actual, expected);

        let state = accounts.get_sync_state("g1").await.unwrap().unwrap();
        assert_eq!(state.gmail_history_id.as_deref(), Some("500"));
        assert!(state.gmail_full_sync_at.is_some());
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn gmail_categories_share_one_message_and_keep_independent_counts() {
        let fixture = Fixture::new("categories").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        for id in ["CATEGORY_PERSONAL", "CATEGORY_PROMOTIONS"] {
            fake.labels.push(GmailLabel {
                id: id.into(),
                name: id.into(),
                system: true,
            });
        }
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec![
                    "INBOX".into(),
                    "UNREAD".into(),
                    "CATEGORY_PERSONAL".into(),
                    "CATEGORY_PROMOTIONS".into(),
                ],
                raw: raw_message("category-test"),
            },
        );
        let (service, _, messages, mailboxes, _) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        for id in ["CATEGORY_PERSONAL", "CATEGORY_PROMOTIONS"] {
            let category = boxes.iter().find(|box_| box_.remote_key == id).unwrap();
            assert_eq!(category.role, "custom");
            assert_eq!(
                messages.count_by_mailbox(category.id).await.unwrap(),
                (1, 1)
            );
        }
        assert_eq!(
            messages.list_by_account("g1", 10, 0).await.unwrap().len(),
            1
        );
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn full_sync_reconciles_existing_labels_unread_and_missing_messages() {
        let fixture = Fixture::new("full-reconcile").await;
        let mut all_labels = labels();
        for id in ["TRASH", "SPAM"] {
            all_labels.push(GmailLabel {
                id: id.into(),
                name: id.into(),
                system: true,
            });
        }
        let mut fake = FakeGmail {
            labels: all_labels,
            ..Default::default()
        };
        for id in ["m1", "m2"] {
            fake.messages.insert(
                id.into(),
                GmailMessage {
                    id: id.into(),
                    label_ids: vec!["INBOX".into(), "UNREAD".into()],
                    raw: raw_message(id),
                },
            );
        }
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        {
            let mut api = shared.0.lock().unwrap();
            api.messages.get_mut("m1").unwrap().label_ids = vec!["Label_1".into(), "TRASH".into()];
            api.messages.remove("m2");
            api.history_pages = vec![Err(GmailApiError::NotFound)];
        }

        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.mode, "full");
        assert_eq!(summary.updated, 2);
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let inbox = boxes
            .iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap();
        let custom = boxes
            .iter()
            .find(|box_| box_.remote_key == "Label_1")
            .unwrap();
        let trash = boxes
            .iter()
            .find(|box_| box_.remote_key == "TRASH")
            .unwrap();
        let spam = boxes.iter().find(|box_| box_.remote_key == "SPAM").unwrap();
        assert_eq!((inbox.total_count, inbox.unread_count), (0, 0));
        assert_eq!((trash.total_count, spam.total_count), (1, 0));
        let m1 = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(m1.flags & i64::from(Flags::SEEN.bits()), 0);
        let mut expected = vec![custom.id, trash.id];
        expected.sort_unstable();
        assert_eq!(
            messages.mailbox_ids_for_message(m1.id).await.unwrap(),
            expected
        );
        let m2 = messages
            .find_by_remote_id("g1", "m2")
            .await
            .unwrap()
            .unwrap();
        assert!(messages
            .mailbox_ids_for_message(m2.id)
            .await
            .unwrap()
            .is_empty());
        {
            let api = shared.0.lock().unwrap();
            assert_eq!(api.raw_get_calls.load(Ordering::SeqCst), 2);
            assert_eq!(api.metadata_get_calls.load(Ordering::SeqCst), 1);
        }
        assert_eq!(
            accounts
                .get_sync_state("g1")
                .await
                .unwrap()
                .unwrap()
                .gmail_history_id
                .as_deref(),
            Some("500")
        );
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn folder_sync_uses_label_lists_and_preserves_other_folders() {
        let fixture = Fixture::new("folder-sync").await;
        let mut all_labels = labels();
        for id in ["SPAM", "TRASH", "SENT", "DRAFT"] {
            all_labels.push(GmailLabel {
                id: id.into(),
                name: id.into(),
                system: true,
            });
        }
        let mut fake = FakeGmail {
            labels: all_labels,
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into(), "UNREAD".into(), "Label_1".into()],
                raw: raw_message("m1"),
            },
        );
        fake.messages.insert(
            "m2".into(),
            GmailMessage {
                id: "m2".into(),
                label_ids: vec!["SPAM".into()],
                raw: raw_message("m2"),
            },
        );
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let ids: HashMap<&str, i64> = boxes
            .iter()
            .map(|box_| (box_.remote_key.as_str(), box_.id))
            .collect();
        {
            let mut api = shared.0.lock().unwrap();
            api.profile_error = Some(GmailApiError::Protocol);
            api.messages.get_mut("m1").unwrap().label_ids =
                vec!["SPAM".into(), "UNREAD".into(), "Label_1".into()];
            api.messages.get_mut("m2").unwrap().label_ids = vec!["TRASH".into()];
            for (id, label) in [("m3", "SENT"), ("m4", "DRAFT")] {
                api.messages.insert(
                    id.into(),
                    GmailMessage {
                        id: id.into(),
                        label_ids: vec![label.into()],
                        raw: raw_message(id),
                    },
                );
            }
        }
        let inbox = service.sync_mailbox("g1", ids["INBOX"]).await.unwrap();
        assert_eq!(
            (inbox.total_count, inbox.unread_count, inbox.removed),
            (0, 0, 1)
        );
        let spam = service.sync_mailbox("g1", ids["SPAM"]).await.unwrap();
        assert_eq!(
            (spam.total_count, spam.unread_count, spam.removed),
            (1, 1, 1)
        );
        let trash = service.sync_mailbox("g1", ids["TRASH"]).await.unwrap();
        assert_eq!(trash.total_count, 1);
        let sent = service.sync_mailbox("g1", ids["SENT"]).await.unwrap();
        let drafts = service.sync_mailbox("g1", ids["DRAFT"]).await.unwrap();
        assert_eq!((sent.total_count, drafts.total_count), (1, 1));
        let m1 = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        let mut labels = messages.mailbox_ids_for_message(m1.id).await.unwrap();
        labels.sort_unstable();
        let mut expected = vec![ids["SPAM"], ids["Label_1"]];
        expected.sort_unstable();
        assert_eq!(labels, expected);
        {
            let api = shared.0.lock().unwrap();
            assert_eq!(api.raw_get_calls.load(Ordering::SeqCst), 4);
            assert_eq!(api.metadata_get_calls.load(Ordering::SeqCst), 0);
            assert_eq!(api.label_list_calls.load(Ordering::SeqCst), 10);
        }
        let state = accounts.get_sync_state("g1").await.unwrap().unwrap();
        assert_eq!(state.gmail_history_id.as_deref(), Some("500"));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn folder_page_failure_does_not_remove_existing_membership() {
        let fixture = Fixture::new("folder-page-failure").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        for id in ["m1", "m2"] {
            fake.messages.insert(
                id.into(),
                GmailMessage {
                    id: id.into(),
                    label_ids: vec!["INBOX".into()],
                    raw: raw_message(id),
                },
            );
        }
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        let inbox = mailboxes
            .list_by_account("g1")
            .await
            .unwrap()
            .into_iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap();
        {
            let mut api = shared.0.lock().unwrap();
            api.label_pages.insert(
                ("INBOX".into(), false, None),
                Ok(GmailMessagePage {
                    messages: vec![GmailMessageRef { id: "m1".into() }],
                    next_page_token: Some("next".into()),
                }),
            );
            api.label_pages.insert(
                ("INBOX".into(), false, Some("next".into())),
                Err(GmailApiError::RateLimit),
            );
        }
        assert!(service.sync_mailbox("g1", inbox.id).await.is_err());
        let m2 = messages
            .find_by_remote_id("g1", "m2")
            .await
            .unwrap()
            .unwrap();
        assert!(messages
            .mailbox_ids_for_message(m2.id)
            .await
            .unwrap()
            .contains(&inbox.id));
        assert_eq!(
            accounts
                .get_sync_state("g1")
                .await
                .unwrap()
                .unwrap()
                .gmail_history_id
                .as_deref(),
            Some("500")
        );
        {
            let mut api = shared.0.lock().unwrap();
            api.label_pages.insert(
                ("INBOX".into(), false, Some("next".into())),
                Ok(GmailMessagePage {
                    messages: vec![],
                    next_page_token: Some("next".into()),
                }),
            );
        }
        assert!(matches!(
            service.sync_mailbox("g1", inbox.id).await,
            Err(CoreError::Protocol(_))
        ));
        assert!(messages
            .mailbox_ids_for_message(m2.id)
            .await
            .unwrap()
            .contains(&inbox.id));
        shared.0.lock().unwrap().label_pages.clear();
        assert_eq!(
            service
                .sync_mailbox("g1", inbox.id)
                .await
                .unwrap()
                .total_count,
            2
        );
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn folder_refresh_updates_unread_without_fetching_known_message() {
        let fixture = Fixture::new("folder-unread").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into(), "UNREAD".into()],
                raw: raw_message("m1"),
            },
        );
        let (service, _, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        let inbox_id = mailboxes
            .list_by_account("g1")
            .await
            .unwrap()
            .into_iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap()
            .id;
        shared
            .0
            .lock()
            .unwrap()
            .messages
            .get_mut("m1")
            .unwrap()
            .label_ids = vec!["INBOX".into()];
        let summary = service.sync_mailbox("g1", inbox_id).await.unwrap();
        assert_eq!(
            (
                summary.total_count,
                summary.unread_count,
                summary.flags_updated
            ),
            (1, 0, 1)
        );
        let message = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(message.flags & i64::from(Flags::SEEN.bits()), 0);
        {
            let api = shared.0.lock().unwrap();
            assert_eq!(api.raw_get_calls.load(Ordering::SeqCst), 1);
            assert_eq!(api.metadata_get_calls.load(Ordering::SeqCst), 0);
        }
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn full_recovery_uses_label_lists_instead_of_per_message_metadata() {
        let fixture = Fixture::new("full-label-lists").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        for index in 0..10 {
            let id = format!("m{index}");
            fake.messages.insert(
                id.clone(),
                GmailMessage {
                    id: id.clone(),
                    label_ids: vec!["INBOX".into(), "UNREAD".into()],
                    raw: raw_message(&id),
                },
            );
        }
        let (service, _, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        {
            let mut api = shared.0.lock().unwrap();
            for message in api.messages.values_mut() {
                message.label_ids = vec!["Label_1".into()];
            }
            api.history_pages = vec![Err(GmailApiError::NotFound)];
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.updated, 10);
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let inbox = boxes
            .iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap();
        let custom = boxes
            .iter()
            .find(|box_| box_.remote_key == "Label_1")
            .unwrap();
        assert_eq!(
            (inbox.total_count, inbox.unread_count, custom.total_count),
            (0, 0, 10)
        );
        let m0 = messages
            .find_by_remote_id("g1", "m0")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(m0.flags & i64::from(Flags::SEEN.bits()), 0);
        {
            let api = shared.0.lock().unwrap();
            assert_eq!(api.raw_get_calls.load(Ordering::SeqCst), 10);
            assert_eq!(api.metadata_get_calls.load(Ordering::SeqCst), 0);
            assert_eq!(api.label_list_calls.load(Ordering::SeqCst), 5);
        }
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn legacy_history_account_backfills_spam_and_trash_only_once() {
        let fixture = Fixture::new("legacy-spam-trash").await;
        let mut all_labels = labels();
        for id in ["SPAM", "TRASH"] {
            all_labels.push(GmailLabel {
                id: id.into(),
                name: id.into(),
                system: true,
            });
        }
        let mut fake = FakeGmail {
            labels: all_labels,
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into()],
                raw: raw_message("m1"),
            },
        );
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        for mailbox in boxes
            .iter()
            .filter(|mailbox| mailbox.role == "spam" || mailbox.role == "trash")
        {
            mailboxes
                .update_sync_state(mailbox.id, None, None, None, None, None, None)
                .await
                .unwrap();
        }
        {
            let mut api = shared.0.lock().unwrap();
            for (id, label) in [("m2", "SPAM"), ("m3", "TRASH")] {
                api.messages.insert(
                    id.into(),
                    GmailMessage {
                        id: id.into(),
                        label_ids: vec![label.into()],
                        raw: raw_message(id),
                    },
                );
            }
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!((summary.mode.as_str(), summary.added), ("history", 2));
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        for mailbox in boxes
            .iter()
            .filter(|mailbox| mailbox.role == "spam" || mailbox.role == "trash")
        {
            assert_eq!(mailbox.total_count, 1);
            assert!(mailbox.last_sync_at.is_some());
        }
        assert!(messages
            .find_by_remote_id("g1", "m2")
            .await
            .unwrap()
            .is_some());
        let first_calls = shared
            .0
            .lock()
            .unwrap()
            .label_list_calls
            .load(Ordering::SeqCst);
        assert_eq!(first_calls, 4);
        service.sync_account("g1").await.unwrap();
        assert_eq!(
            shared
                .0
                .lock()
                .unwrap()
                .label_list_calls
                .load(Ordering::SeqCst),
            first_calls
        );
        assert_eq!(
            accounts
                .get_sync_state("g1")
                .await
                .unwrap()
                .unwrap()
                .gmail_history_id
                .as_deref(),
            Some("500")
        );
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn gmail_readonly_messages_never_reach_imap_mutations() {
        use crate::adapters::secrets::MemorySecretStore;
        use crate::adapters::ImapClient;
        use crate::services::sync::SyncService;

        let fixture = Fixture::new("readonly-imap-guard").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into(), "UNREAD".into()],
                raw: raw_message("m1"),
            },
        );
        let (gmail, accounts, messages, mailboxes, _) = build(&fixture, fake).await;
        gmail.sync_account("g1").await.unwrap();
        let inbox = mailboxes
            .list_by_account("g1")
            .await
            .unwrap()
            .into_iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap();
        let message = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        let imap = SyncService::new(
            Arc::new(ImapClient::new()),
            Arc::new(ImapClient::new()),
            Arc::new(MemorySecretStore::new()),
            fixture.store.clone(),
            accounts,
            mailboxes,
            messages,
        );
        assert!(matches!(
            imap.mark_seen(message.id).await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            imap.mark_messages_seen(inbox.id, &[message.id]).await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            imap.mark_mailbox_seen(inbox.id).await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            imap.move_messages(inbox.id, &[message.id], "trash").await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            imap.move_mailbox_messages(inbox.id, "trash").await,
            Err(CoreError::Unsupported(_))
        ));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn failed_second_page_keeps_cursor_and_retry_finishes_without_raw_refetch() {
        let fixture = Fixture::new("full-retry").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        for id in ["m1", "m2"] {
            fake.messages.insert(
                id.into(),
                GmailMessage {
                    id: id.into(),
                    label_ids: vec!["INBOX".into()],
                    raw: raw_message(id),
                },
            );
        }
        let first = GmailMessagePage {
            messages: vec![GmailMessageRef { id: "m1".into() }],
            next_page_token: Some("page-2".into()),
        };
        fake.list_pages.insert(None, Ok(first));
        fake.list_pages
            .insert(Some("page-2".into()), Err(GmailApiError::RateLimit));
        let (service, accounts, messages, _, shared) = build(&fixture, fake).await;
        assert!(service.sync_account("g1").await.is_err());
        assert!(accounts
            .get_sync_state("g1")
            .await
            .unwrap()
            .unwrap()
            .gmail_history_id
            .is_none());
        assert!(messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .is_some());
        {
            let mut api = shared.0.lock().unwrap();
            api.list_pages.insert(
                Some("page-2".into()),
                Ok(GmailMessagePage {
                    messages: vec![GmailMessageRef { id: "m2".into() }],
                    next_page_token: None,
                }),
            );
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.added, 1);
        assert_eq!(summary.history_id, "500");
        {
            let api = shared.0.lock().unwrap();
            assert_eq!(api.raw_get_calls.load(Ordering::SeqCst), 2);
            assert_eq!(api.metadata_get_calls.load(Ordering::SeqCst), 1);
        }
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn partial_history_failure_replays_events_without_advancing_cursor() {
        let fixture = Fixture::new("history-retry").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into()],
                raw: raw_message("m1"),
            },
        );
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        {
            let mut api = shared.0.lock().unwrap();
            api.history_pages = vec![Ok(GmailHistoryPage {
                history_id: Some("777".into()),
                next_page_token: None,
                events: vec![
                    GmailHistoryEvent::LabelsRemoved {
                        id: "m1".into(),
                        label_ids: vec!["INBOX".into()],
                    },
                    GmailHistoryEvent::MessageAdded {
                        id: "m2".into(),
                        label_ids: vec!["INBOX".into()],
                    },
                ],
            })];
        }
        assert!(service.sync_account("g1").await.is_err());
        assert_eq!(
            accounts
                .get_sync_state("g1")
                .await
                .unwrap()
                .unwrap()
                .gmail_history_id
                .as_deref(),
            Some("500")
        );
        let m1 = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert!(messages
            .mailbox_ids_for_message(m1.id)
            .await
            .unwrap()
            .is_empty());
        shared.0.lock().unwrap().messages.insert(
            "m2".into(),
            GmailMessage {
                id: "m2".into(),
                label_ids: vec!["INBOX".into()],
                raw: raw_message("m2"),
            },
        );
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.history_id, "777");
        let inbox = mailboxes
            .list_by_account("g1")
            .await
            .unwrap()
            .into_iter()
            .find(|box_| box_.remote_key == "INBOX")
            .unwrap();
        assert_eq!(inbox.total_count, 1);
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn history_sync_applies_label_changes_adds_and_deletes() {
        let fixture = Fixture::new("history").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into(), "UNREAD".into()],
                raw: raw_message("existing"),
            },
        );
        let (service, accounts, messages, mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        shared.0.lock().unwrap().messages.insert(
            "m2".into(),
            GmailMessage {
                id: "m2".into(),
                label_ids: vec!["INBOX".into(), "Label_2".into()],
                raw: raw_message("added-by-history"),
            },
        );

        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let by_key: HashMap<&str, i64> = boxes
            .iter()
            .map(|b| (b.remote_key.as_str(), b.id))
            .collect();
        let stored = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        let m2_path = stored.blob_sha256.clone().unwrap();
        assert_eq!(
            messages.mailbox_ids_for_message(stored.id).await.unwrap(),
            vec![by_key["INBOX"]]
        );

        {
            let mut f = shared.0.lock().unwrap();
            f.history_pages = vec![Ok(GmailHistoryPage {
                history_id: Some("777".into()),
                next_page_token: None,
                events: vec![
                    GmailHistoryEvent::LabelsRemoved {
                        id: "m1".into(),
                        label_ids: vec!["UNREAD".into()],
                    },
                    GmailHistoryEvent::LabelsAdded {
                        id: "m1".into(),
                        label_ids: vec!["Label_1".into(), "STARRED".into()],
                    },
                    GmailHistoryEvent::MessageAdded {
                        id: "m2".into(),
                        label_ids: vec!["INBOX".into(), "Label_2".into()],
                    },
                    GmailHistoryEvent::LabelsRemoved {
                        id: "m1".into(),
                        label_ids: vec!["INBOX".into()],
                    },
                ],
            })];
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.mode, "history");
        assert_eq!(summary.added, 1);
        assert_eq!(summary.updated, 3);
        assert_eq!(summary.history_id, "777");

        let mut labels_m1 = messages.mailbox_ids_for_message(stored.id).await.unwrap();
        labels_m1.sort_unstable();
        assert_eq!(labels_m1, vec![by_key["Label_1"]]);
        let refreshed = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(refreshed.flags & i64::from(Flags::SEEN.bits()), 0);
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let custom = boxes
            .iter()
            .find(|box_| box_.remote_key == "Label_1")
            .unwrap();
        assert_eq!((custom.total_count, custom.unread_count), (1, 0));
        assert!(messages
            .find_by_remote_id("g1", "m2")
            .await
            .unwrap()
            .is_some());
        assert!(!m2_path.is_empty());
        let state = accounts.get_sync_state("g1").await.unwrap().unwrap();
        assert_eq!(state.gmail_history_id.as_deref(), Some("777"));

        {
            let mut f = shared.0.lock().unwrap();
            f.history_pages = vec![Ok(GmailHistoryPage {
                history_id: Some("790".into()),
                next_page_token: None,
                events: vec![
                    GmailHistoryEvent::LabelsAdded {
                        id: "m1".into(),
                        label_ids: vec!["UNREAD".into()],
                    },
                    GmailHistoryEvent::MessageDeleted { id: "m2".into() },
                ],
            })];
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.deleted, 1);
        let refreshed = messages
            .find_by_remote_id("g1", "m1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(refreshed.flags & i64::from(Flags::SEEN.bits()), 0);
        let boxes = mailboxes.list_by_account("g1").await.unwrap();
        let custom = boxes
            .iter()
            .find(|box_| box_.remote_key == "Label_1")
            .unwrap();
        assert_eq!((custom.total_count, custom.unread_count), (1, 1));
        assert!(messages
            .find_by_remote_id("g1", "m2")
            .await
            .unwrap()
            .is_none());
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn stale_history_cursor_falls_back_to_full_sync() {
        let fixture = Fixture::new("stale").await;
        let mut fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        fake.messages.insert(
            "m1".into(),
            GmailMessage {
                id: "m1".into(),
                label_ids: vec!["INBOX".into()],
                raw: raw_message("only"),
            },
        );
        let (service, accounts, _messages, _mailboxes, shared) = build(&fixture, fake).await;
        service.sync_account("g1").await.unwrap();
        {
            let mut f = shared.0.lock().unwrap();
            f.history_pages = vec![Err(GmailApiError::NotFound)];
        }
        let summary = service.sync_account("g1").await.unwrap();
        assert_eq!(summary.mode, "full");
        assert_eq!(summary.added, 0);
        assert_eq!(summary.history_id, "500");
        let state = accounts.get_sync_state("g1").await.unwrap().unwrap();
        assert_eq!(state.gmail_history_id.as_deref(), Some("500"));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn scope_required_maps_to_gmail_scope_required_error() {
        let fixture = Fixture::new("scope").await;
        let fake = FakeGmail {
            profile_error: Some(GmailApiError::ScopeRequired),
            labels_error: Some(GmailApiError::ScopeRequired),
            ..Default::default()
        };
        let (service, _accounts, _messages, _mailboxes, _shared) = build(&fixture, fake).await;
        let err = service.sync_account("g1").await.unwrap_err();
        assert!(matches!(
            err,
            CoreError::OAuth(OAuthError::GmailScopeRequired)
        ));
        let err = service.refresh_labels("g1").await.unwrap_err();
        assert!(matches!(
            err,
            CoreError::OAuth(OAuthError::GmailScopeRequired)
        ));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn gmail_403_reason_survives_service_mapping() {
        let fixture = Fixture::new("api-disabled").await;
        let fake = FakeGmail {
            profile_error: Some(GmailApiError::ApiDisabled),
            ..Default::default()
        };
        let (service, _accounts, _messages, _mailboxes, _shared) = build(&fixture, fake).await;
        let err = service.sync_account("g1").await.unwrap_err();
        assert!(matches!(
            err,
            CoreError::GmailApi(GmailFailure::ApiDisabled)
        ));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn refresh_labels_removes_deleted_labels() {
        let fixture = Fixture::new("labels").await;
        let fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        let (service, _accounts, _messages, mailboxes, shared) = build(&fixture, fake).await;
        service.refresh_labels("g1").await.unwrap();
        assert_eq!(mailboxes.list_by_account("g1").await.unwrap().len(), 3);
        {
            let mut f = shared.0.lock().unwrap();
            f.labels.retain(|l| l.id != "Label_2");
        }
        let refreshed = service.refresh_labels("g1").await.unwrap();
        let keys: HashSet<String> = refreshed.into_iter().map(|b| b.remote_key).collect();
        assert!(!keys.contains("Label_2"));
        assert!(keys.contains("Label_1"));
        fixture.cleanup().await;
    }

    #[tokio::test]
    async fn empty_labels_response_preserves_existing_mailboxes() {
        let fixture = Fixture::new("empty-labels").await;
        let fake = FakeGmail {
            labels: labels(),
            ..Default::default()
        };
        let (service, _accounts, _messages, mailboxes, shared) = build(&fixture, fake).await;
        service.refresh_labels("g1").await.unwrap();
        let before = mailboxes.list_by_account("g1").await.unwrap();
        shared.0.lock().unwrap().labels.clear();
        assert!(matches!(
            service.refresh_labels("g1").await,
            Err(CoreError::Protocol(_))
        ));
        assert_eq!(mailboxes.list_by_account("g1").await.unwrap(), before);
        fixture.cleanup().await;
    }

    #[test]
    fn draft_request_body_includes_thread_id_only_for_replies() {
        let plain = draft_request_body("cmF3", None);
        assert_eq!(plain["message"]["raw"], "cmF3");
        assert!(plain["message"].get("threadId").is_none());
        let reply = draft_request_body("cmF3", Some("thread-1"));
        assert_eq!(reply["message"]["raw"], "cmF3");
        assert_eq!(reply["message"]["threadId"], "thread-1");
    }

    #[test]
    fn base64url_decodes_raw_message_and_rejects_garbage() {
        let encoded = b64url(b"hello gmail");
        assert_eq!(decode_base64url(&encoded).unwrap(), b"hello gmail");
        assert_eq!(decode_base64url("aGVsbG8=").unwrap(), b"hello");
        assert!(decode_base64url("***").is_err());
    }

    #[test]
    fn virtual_labels_are_not_folders_and_roles_are_mapped() {
        for id in ["UNREAD", "STARRED", "IMPORTANT", "CHAT"] {
            assert!(is_virtual_label(id));
        }
        assert!(!is_virtual_label("INBOX"));
        assert!(!is_virtual_label("CATEGORY_PERSONAL"));
        assert!(!is_virtual_label("Label_1"));
        let label = |id: &str| GmailLabel {
            id: id.into(),
            name: id.into(),
            system: true,
        };
        assert_eq!(label_role(&label("INBOX")), MailboxRole::Inbox);
        assert_eq!(label_role(&label("SENT")), MailboxRole::Sent);
        for category in [
            "CATEGORY_PERSONAL",
            "CATEGORY_PROMOTIONS",
            "CATEGORY_SOCIAL",
            "CATEGORY_UPDATES",
            "CATEGORY_FORUMS",
        ] {
            assert_eq!(label_role(&label(category)), MailboxRole::Custom);
        }
        assert_eq!(label_role(&label("SPAM")), MailboxRole::Spam);
        assert_eq!(label_role(&label("Label_1")), MailboxRole::Custom);
        assert_eq!(query_value("a b/c"), "a%20b%2Fc");
    }
}
