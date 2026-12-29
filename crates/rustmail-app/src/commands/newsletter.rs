//! IPC-команды этапа 6.7: рассылки, безопасная отписка, локальная блокировка.
//!
//! Метаданные рассылки уже нормализованы при разборе MIME и лежат в SQLite;
//! UI не разбирает сырой MIME и не строит запросы сам.

use chrono::{DateTime, Utc};
use rustmail_core::adapters::newsletter::validate_email;
use rustmail_core::adapters::sqlite::blocked::{BlockedSender, BlockedSenderRepo};
use rustmail_core::adapters::sqlite::messages::MessageRecord;
use rustmail_core::adapters::sqlite::MessageRepo;
use rustmail_core::services::unsubscribe::{self, MailtoPlan, OneClickOutcome, UnsubscribePlan};
use serde::Serialize;
use tauri::State;

use super::messages::MessageView;
use super::CommandError;
use crate::setup::StorageState;

/// Нормализованная информация о рассылке для блока в просмотрщике.
#[derive(Debug, Serialize)]
pub struct NewsletterView {
    pub list_id: Option<String>,
    pub list_name: Option<String>,
    pub sender_email: Option<String>,
    pub unsubscribe: UnsubscribePlan,
    pub archive_url: Option<String>,
}

/// Результат просмотра всех писем одной рассылки.
#[derive(Debug, Serialize)]
pub struct NewsletterMessages {
    /// `list` — фильтр по List-ID; `sender` — fallback по адресу отправителя.
    pub mode: &'static str,
    pub key: String,
    pub total: i64,
    pub messages: Vec<MessageView>,
}

#[derive(Debug, Serialize)]
pub struct BlockedSenderView {
    pub email: String,
    pub created_at: DateTime<Utc>,
}

/// Единая нормализация адреса отправителя: из строки заголовка `Имя <addr>`
/// берётся чистый адрес и проходит `validate_email`.
pub(crate) fn normalized_sender_email(raw: &str) -> Option<String> {
    let address = super::messages::parse_address_public(raw);
    validate_email(&address.email)
}

/// Строит представление о рассылке из записи письма; `None` для обычных писем
/// или писем без полезных данных.
pub fn newsletter_view(record: &MessageRecord) -> Option<NewsletterView> {
    if !record.is_newsletter {
        return None;
    }
    let plan = unsubscribe::plan(record)?;
    let meta = record.newsletter_meta();
    let sender_email = normalized_sender_email(&record.from_addr);
    Some(NewsletterView {
        list_id: meta.list_id,
        list_name: meta.list_name,
        sender_email,
        unsubscribe: plan,
        archive_url: meta.list_archive,
    })
}

fn to_message_view(record: &MessageRecord) -> MessageView {
    MessageView {
        id: record.id,
        // Письма рассылки показываются вне конкретной папки.
        folder_id: 0,
        from: super::messages::parse_address_public(&record.from_addr),
        subject: record.subject.clone(),
        snippet: record.snippet.clone(),
        sent_at: DateTime::<Utc>::from_timestamp(record.sent_at, 0)
            .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default()),
        is_unread: (record.flags & i64::from(rustmail_core::domain::message::Flags::SEEN.bits()))
            == 0,
        has_attachments: record.has_attachments,
        has_remote_content: record.has_remote_content,
    }
}

async fn load_record(state: &StorageState, message_id: i64) -> Result<MessageRecord, CommandError> {
    MessageRepo::new(state.pool.clone())
        .get(message_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "письмо не найдено"))
}

/// Выполняет подтверждённую пользователем RFC 8058 One-Click отписку.
/// Повторные запросы автоматически не отправляются.
#[tauri::command]
pub async fn newsletter_one_click(
    message_id: i64,
    state: State<'_, StorageState>,
) -> Result<OneClickOutcome, CommandError> {
    let record = load_record(&state, message_id).await?;
    let plan = unsubscribe::plan(&record)
        .ok_or_else(|| CommandError::new("not_newsletter", "письмо не относится к рассылке"))?;
    if !plan.one_click {
        return Err(CommandError::new(
            "one_click_unavailable",
            "рассылка не подтверждает отписку в один клик",
        ));
    }
    let url = plan
        .https_url
        .ok_or_else(|| CommandError::new("unsubscribe_unavailable", "нет ссылки для отписки"))?;
    let roots = unsubscribe::tls_roots();
    unsubscribe::run_one_click(&url, &roots)
        .await
        .map_err(CommandError::from)
}

/// Открывает подготовленный mailto-запрос отписки системным почтовым
/// обработчиком. Вызывается только после подтверждения в интерфейсе.
#[tauri::command]
pub async fn newsletter_open_mailto(
    message_id: i64,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    let record = load_record(&state, message_id).await?;
    let meta = record.newsletter_meta();
    if !meta.is_newsletter {
        return Err(CommandError::new(
            "not_newsletter",
            "письмо не относится к рассылке",
        ));
    }
    let stored = meta
        .unsubscribe_mailto
        .ok_or_else(|| CommandError::new("unsubscribe_unavailable", "нет адреса для отписки"))?;
    // Повторная проверка сохранённого значения перед передачей оболочке.
    let plan: MailtoPlan = unsubscribe::mailto_plan(&stored).ok_or_else(|| {
        CommandError::new("unsubscribe_unavailable", "некорректный адрес отписки")
    })?;
    let _ = plan;
    super::link::open_mailto_confirmed(&stored, Some(message_id))?;
    Ok(())
}

/// Все письма аккаунта одной рассылки: по List-ID, иначе (fallback) по
/// нормализованному адресу отправителя. Использует существующий список писем.
#[tauri::command]
pub async fn newsletter_messages(
    account_id: String,
    list_id: Option<String>,
    sender: Option<String>,
    limit: Option<i64>,
    state: State<'_, StorageState>,
) -> Result<NewsletterMessages, CommandError> {
    let list_id = list_id
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let sender = match sender {
        Some(raw) => Some(validate_email(&raw).ok_or_else(|| {
            CommandError::new("invalid_sender", "некорректный адрес отправителя")
        })?),
        None => None,
    };
    if list_id.is_none() && sender.is_none() {
        return Err(CommandError::new(
            "invalid_target",
            "не указан список или отправитель",
        ));
    }
    let repo = MessageRepo::new(state.pool.clone());
    let (mode, key) = match (&list_id, &sender) {
        (Some(id), _) => ("list", id.clone()),
        (None, Some(address)) => ("sender", address.clone()),
        _ => unreachable!(),
    };
    let limit = limit.unwrap_or(200).clamp(1, 500);
    let total = repo
        .count_by_newsletter(&account_id, list_id.as_deref(), sender.as_deref())
        .await?;
    let records = repo
        .list_by_newsletter(&account_id, list_id.as_deref(), sender.as_deref(), limit)
        .await?;
    Ok(NewsletterMessages {
        mode,
        key,
        total,
        messages: records.iter().map(to_message_view).collect(),
    })
}

/// Сохраняет локальное правило блокировки отправителя. Письма не удаляются,
/// провайдеру команды не отправляются.
#[tauri::command]
pub async fn block_sender(
    account_id: String,
    email: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    let now = Utc::now().timestamp();
    BlockedSenderRepo::new(state.pool.clone())
        .block(&account_id, &email, now)
        .await?;
    Ok(())
}

#[tauri::command]
pub async fn unblock_sender(
    account_id: String,
    email: String,
    state: State<'_, StorageState>,
) -> Result<bool, CommandError> {
    Ok(BlockedSenderRepo::new(state.pool.clone())
        .unblock(&account_id, &email)
        .await?)
}

#[tauri::command]
pub async fn list_blocked_senders(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<Vec<BlockedSenderView>, CommandError> {
    let rows: Vec<BlockedSender> = BlockedSenderRepo::new(state.pool.clone())
        .list(&account_id)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| BlockedSenderView {
            email: row.email,
            created_at: DateTime::<Utc>::from_timestamp(row.created_at, 0)
                .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default()),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_display_name_to_pure_email() {
        assert_eq!(
            normalized_sender_email("blocked <blocked-sender@example.com>"),
            Some("blocked-sender@example.com".into())
        );
    }

    #[test]
    fn extracts_pure_email_from_header_variants() {
        assert_eq!(
            normalized_sender_email("blocked-sender@example.com"),
            Some("blocked-sender@example.com".into())
        );
        assert_eq!(
            normalized_sender_email("\"Blocked Sender, Inc.\" <blocked-sender@example.com>"),
            Some("blocked-sender@example.com".into())
        );
        assert_eq!(
            normalized_sender_email("Новости рассылки <blocked-sender@example.com>"),
            Some("blocked-sender@example.com".into())
        );
        assert_eq!(
            normalized_sender_email("  blocked   <  blocked-sender@example.com  >"),
            Some("blocked-sender@example.com".into())
        );
    }

    #[test]
    fn rejects_invalid_addresses() {
        assert_eq!(normalized_sender_email(""), None);
        assert_eq!(normalized_sender_email("blocked"), None);
        assert_eq!(normalized_sender_email("blocked <not-an-email>"), None);
        assert_eq!(normalized_sender_email("<blocked-sender@example.com"), None);
        assert_eq!(normalized_sender_email("news@@example.com"), None);
        assert_eq!(normalized_sender_email("a@b.com\r\nBcc: x@y.com"), None);
    }
}
