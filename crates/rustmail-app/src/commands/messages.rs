//! IPC-команды получения и просмотра реальных писем из локального хранилища.

use std::time::Instant;

use chrono::{DateTime, Utc};
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::mime::{
    inline_cid_images, parse_message, sanitize_html, NEWSLETTER_VERSION, SANITIZER_VERSION,
};
use rustmail_core::adapters::sqlite::blocked::BlockedSenderRepo;
use rustmail_core::adapters::sqlite::messages::{
    AttachmentRecord, MessageCursor, MessageFilter, MessageRecord, MessageSort,
};
use rustmail_core::adapters::sqlite::{
    AccountRepo, BlobRepo, MailboxRepo, MessageRepo, NewAttachment,
};
use rustmail_core::domain::message::{Address, Flags};
use rustmail_core::services::images::{
    data_uri, load_remote_images as load_remote_images_core, MAX_IMAGES_PER_MESSAGE,
};
use rustmail_core::services::sync::{
    AccountSyncSummary, BulkResult, RestoreResult, SyncService, SyncSummary,
};
use rustmail_core::services::sync_backend::{backend_for, SyncBackend};
use rustmail_core::services::sync_coordinator::{SyncPermit, SyncSource};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use super::html::frame_document;
use super::CommandError;
use crate::setup::StorageState;

#[derive(Debug, Serialize)]
pub struct MessageView {
    pub id: i64,
    pub folder_id: i64,
    pub from: Address,
    pub subject: String,
    pub snippet: String,
    pub sent_at: DateTime<Utc>,
    pub is_unread: bool,
    pub has_attachments: bool,
    pub has_remote_content: bool,
}

#[derive(Debug, Serialize)]
pub struct AttachmentView {
    pub id: i64,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub content_id: Option<String>,
    pub is_inline: bool,
}

#[derive(Debug, Serialize)]
pub struct MessageBodyView {
    pub id: i64,
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Message-ID исходного письма — для In-Reply-To/References ответа.
    pub rfc_message_id: Option<String>,
    pub sent_at: DateTime<Utc>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// Санитизированный фрагмент тела (ammonia) без iframe-обёртки — для цитаты.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_fragment: Option<String>,
    pub attachments: Vec<AttachmentView>,
    pub has_remote_content: bool,
    /// Нормализованные данные рассылки; `None` для обычных писем.
    pub newsletter: Option<super::newsletter::NewsletterView>,
    /// Отправитель в локальном списке блокировки аккаунта.
    pub sender_blocked: bool,
}

/// Нужен соседнему модулю команд для единого форматирования отправителя.
pub(crate) fn parse_address_public(raw: &str) -> Address {
    parse_address(raw)
}

fn parse_address(raw: &str) -> Address {
    let trimmed = raw.trim();
    if let (Some(start), Some(end)) = (trimmed.find('<'), trimmed.rfind('>')) {
        if end > start + 1 {
            let email = trimmed[start + 1..end].trim().to_string();
            let name = trimmed[..start].trim().trim_matches('"').to_string();
            return Address {
                name: if name.is_empty() { None } else { Some(name) },
                email,
            };
        }
    }
    Address {
        name: None,
        email: trimmed.to_string(),
    }
}

fn parse_address_list(raw: &str) -> Vec<Address> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    raw.split(',')
        .map(parse_address)
        .filter(|a| !a.email.is_empty())
        .collect()
}

fn from_ts(ts: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_else(Utc::now))
}

#[derive(Debug, Serialize)]
pub struct MessagePage {
    pub messages: Vec<MessageView>,
    /// Курсор следующей страницы; None — писем больше нет.
    pub next_cursor: Option<String>,
}

#[tauri::command]
pub async fn list_messages(
    mailbox_id: i64,
    sort: Option<String>,
    filter: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
    state: State<'_, StorageState>,
) -> Result<MessagePage, CommandError> {
    let sort = match sort.as_deref() {
        Some(raw) => MessageSort::parse(raw).map_err(CommandError::from)?,
        None => MessageSort::Newest,
    };
    let filter = match filter.as_deref() {
        Some(raw) => MessageFilter::parse(raw).map_err(CommandError::from)?,
        None => MessageFilter::All,
    };
    let cursor = match cursor.as_deref() {
        Some(raw) => Some(MessageCursor::decode(raw)?),
        None => None,
    };
    let repo = MessageRepo::new(state.pool.clone());
    let (records, has_more) = repo
        .list_page_filtered(
            mailbox_id,
            sort,
            filter,
            cursor.as_ref(),
            limit.unwrap_or(200),
        )
        .await?;
    let next_cursor = if has_more {
        records
            .last()
            .map(|record| MessageRepo::cursor_from_filtered(sort, filter, record).encode())
    } else {
        None
    };
    let messages = records
        .into_iter()
        .map(|record| MessageView {
            id: record.id,
            folder_id: mailbox_id,
            from: parse_address(&record.from_addr),
            subject: record.subject,
            snippet: record.snippet,
            sent_at: from_ts(record.sent_at),
            is_unread: !Flags::from_bits_truncate(record.flags as u32).contains(Flags::SEEN),
            has_attachments: record.has_attachments,
            has_remote_content: record.has_remote_content,
        })
        .collect();
    Ok(MessagePage {
        messages,
        next_cursor,
    })
}

pub(crate) fn sync_service(state: &StorageState) -> SyncService {
    SyncService::new(
        state.probe.clone(),
        state.fetcher.clone(),
        state.secrets.clone(),
        state.blobs.clone(),
        AccountRepo::new(state.pool.clone()),
        MailboxRepo::new(state.pool.clone()),
        MessageRepo::new(state.pool.clone()),
    )
}

/// Ручная синхронизация использует ту же эксклюзивную блокировку, что и
/// фоновый менеджер: пока фоновая синхронизация выполняется, ручная команда
/// получает `sync_busy`, и наоборот. Пропуск освобождается в `Drop`.
pub(crate) fn try_acquire_sync_lock(state: &StorageState) -> Option<SyncPermit> {
    state.sync.try_acquire(SyncSource::Manual)
}

pub(crate) fn acquire_sync_lock(state: &StorageState) -> Result<SyncPermit, CommandError> {
    try_acquire_sync_lock(state)
        .ok_or_else(|| CommandError::new("sync_busy", "Синхронизация уже выполняется"))
}

#[tauri::command]
pub async fn sync_mailbox(
    account_id: String,
    mailbox_id: i64,
    state: State<'_, StorageState>,
) -> Result<SyncSummary, CommandError> {
    let guard = acquire_sync_lock(&state)?;
    let result = state
        .sync_router
        .sync_mailbox(&account_id, mailbox_id)
        .await;
    drop(guard);
    match result {
        Ok(summary) => {
            tracing::info!(
                mailbox_id,
                fetched = summary.fetched,
                stored = summary.stored,
                duplicates = summary.duplicates,
                deleted = summary.deleted,
                skipped = summary.skipped_malformed,
                "синхронизация папки завершена"
            );
            Ok(summary)
        }
        Err(err) => {
            tracing::warn!(mailbox_id, error = %err, "ошибка синхронизации папки");
            Err(err.into())
        }
    }
}

/// Синхронизирует все папки аккаунта последовательно. Ошибка одной папки не
/// прерывает остальные и возвращается в `results`; ход работы передаётся
/// событиями `sync-progress`.
#[tauri::command]
pub async fn sync_account(
    account_id: String,
    app: AppHandle,
    state: State<'_, StorageState>,
) -> Result<AccountSyncSummary, CommandError> {
    let guard = acquire_sync_lock(&state)?;
    let result = state
        .sync_router
        .sync_account_with_progress(&account_id, move |progress| {
            if let Err(err) = app.emit("sync-progress", &progress) {
                tracing::warn!(error = %err, "не удалось отправить событие прогресса");
            }
        })
        .await;
    drop(guard);
    match result {
        Ok(summary) => {
            tracing::info!(
                account_id = %summary.account_id,
                total = summary.folders_total,
                succeeded = summary.folders_succeeded,
                failed = summary.folders_failed,
                fetched = summary.fetched,
                stored = summary.stored,
                "синхронизация аккаунта завершена"
            );
            Ok(summary)
        }
        Err(err) => {
            tracing::warn!(account_id = %account_id, error = %err, "ошибка синхронизации аккаунта");
            Err(err.into())
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SeenResult {
    pub is_unread: bool,
}

/// Ставит флаг `\Seen` на сервере и только после его успеха обновляет
/// локальную копию. При ошибке сервера письмо остаётся непрочитанным.
async fn message_backend(
    state: &StorageState,
    message_id: i64,
) -> Result<SyncBackend, CommandError> {
    let message = MessageRepo::new(state.pool.clone())
        .get(message_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "письмо не найдено"))?;
    let account = AccountRepo::new(state.pool.clone())
        .get(&message.account_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "аккаунт не найден"))?;
    Ok(backend_for(&account)?)
}

async fn mailbox_backend(
    state: &StorageState,
    mailbox_id: i64,
) -> Result<SyncBackend, CommandError> {
    let mailbox = MailboxRepo::new(state.pool.clone())
        .get(mailbox_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "папка не найдена"))?;
    let account = AccountRepo::new(state.pool.clone())
        .get(&mailbox.account_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "аккаунт не найден"))?;
    Ok(backend_for(&account)?)
}

#[tauri::command]
pub async fn mark_message_seen(
    message_id: i64,
    state: State<'_, StorageState>,
) -> Result<SeenResult, CommandError> {
    if message_backend(&state, message_id).await? == SyncBackend::GmailRest {
        let is_unread = state.gmail.mark_read(message_id, true).await?;
        return Ok(SeenResult { is_unread });
    }
    let service = sync_service(&state);
    match service.mark_seen(message_id).await {
        Ok(changed) => {
            tracing::debug!(message_id, changed, "письмо отмечено прочитанным");
            Ok(SeenResult { is_unread: false })
        }
        Err(err) => {
            tracing::warn!(message_id, error = %err, "не удалось отметить письмо прочитанным");
            Err(err.into())
        }
    }
}

/// Отмечает письмо непрочитанным (Gmail REST; для IMAP не поддерживается).
#[tauri::command]
pub async fn mark_message_unread(
    message_id: i64,
    state: State<'_, StorageState>,
) -> Result<SeenResult, CommandError> {
    if message_backend(&state, message_id).await? != SyncBackend::GmailRest {
        return Err(rustmail_core::error::CoreError::Unsupported(
            "отметка непрочитанным поддерживается только для Gmail",
        )
        .into());
    }
    let is_unread = state.gmail.mark_read(message_id, false).await?;
    Ok(SeenResult { is_unread })
}

#[tauri::command]
pub async fn message_body(
    message_id: i64,
    op_id: Option<u64>,
    state: State<'_, StorageState>,
) -> Result<MessageBodyView, CommandError> {
    let started = Instant::now();
    let repo = MessageRepo::new(state.pool.clone());
    let mark = Instant::now();
    let mut record = repo
        .get(message_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "письмо не найдено"))?;
    let get_ms = mark.elapsed().as_millis() as u64;
    let mark = Instant::now();
    refresh_parsed_if_stale(&repo, &state.blobs, &mut record).await?;
    let refresh_ms = mark.elapsed().as_millis() as u64;
    let blocked = BlockedSenderRepo::new(state.pool.clone());
    let mark = Instant::now();
    let body = repo.get_body(message_id).await?.unwrap_or_default();
    let attachments = repo.attachments_for_message(message_id).await?;
    let body_ms = mark.elapsed().as_millis() as u64;
    // Встроенные изображения с Content-ID подставляются как data:URI из
    // BlobStore; сам документ по-прежнему проходит через ammonia и CSP.
    let mark = Instant::now();
    let cid_images = collect_cid_images(&state.blobs, &attachments);
    let cid_ms = mark.elapsed().as_millis() as u64;
    let mark = Instant::now();
    let html = body.html_safe.as_deref().map(|fragment| {
        let inlined = inline_cid_images(fragment, &cid_images);
        frame_document(&record.subject, &inlined)
    });
    let html_ms = mark.elapsed().as_millis() as u64;
    let newsletter = super::newsletter::newsletter_view(&record);
    let listed_attachments = attachments
        .iter()
        .filter(|a| is_listed_attachment(a))
        .count();
    let sender_blocked = match super::newsletter::normalized_sender_email(&record.from_addr) {
        Some(email) => blocked
            .is_blocked(&record.account_id, &email)
            .await
            .unwrap_or(false),
        None => false,
    };
    tracing::debug!(
        op_id = op_id.unwrap_or(0),
        message_id,
        get_ms,
        refresh_ms,
        body_ms,
        cid_ms,
        html_ms,
        total_ms = started.elapsed().as_millis() as u64,
        html_bytes = html.as_ref().map_or(0, |doc| doc.len()) as u64,
        cid_images = cid_images.len(),
        attachments = listed_attachments,
        "открытие письма"
    );
    Ok(MessageBodyView {
        id: record.id,
        subject: record.subject,
        from: parse_address(&record.from_addr),
        to: parse_address_list(&record.to_addr),
        cc: parse_address_list(&record.cc_addr),
        rfc_message_id: record.rfc_message_id.clone(),
        sent_at: from_ts(record.sent_at),
        text: body
            .text_plain
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| record.snippet.clone()),
        html,
        html_fragment: body.html_safe.clone(),
        attachments: attachments
            .into_iter()
            // Встроенные картинки с Content-ID уже в HTML; в списке вложений
            // остаются только настоящие вложения.
            .filter(is_listed_attachment)
            .map(|a| AttachmentView {
                id: a.id,
                filename: a.filename,
                mime: a.mime,
                size: a.size,
                content_id: a.content_id,
                is_inline: a.is_inline,
            })
            .collect(),
        has_remote_content: record.has_remote_content,
        newsletter,
        sender_blocked,
    })
}

/// Переразбирает письмо из исходного EML-блоба, если оно сохранено старой
/// версией санитайзера: тогда в HTML возвращаются `cid:`/`data:`-картинки,
/// а классификация вложений обновляется без повторной синхронизации.
async fn refresh_parsed_if_stale(
    repo: &MessageRepo,
    blobs: &BlobStore,
    record: &mut MessageRecord,
) -> Result<(), CommandError> {
    if record.sanitizer_version >= SANITIZER_VERSION
        && record.newsletter_version >= NEWSLETTER_VERSION
    {
        return Ok(());
    }
    let Some(sha) = record.blob_sha256.as_deref() else {
        return Ok(());
    };
    let Ok(raw) = blobs.get(sha) else {
        return Ok(());
    };
    let Ok(parsed) = parse_message(&raw) else {
        return Ok(());
    };
    repo.upsert_body(
        record.id,
        parsed.html_safe.as_deref(),
        Some(parsed.text_plain.as_str()),
    )
    .await?;
    let mut attachments = Vec::with_capacity(parsed.attachments.len());
    let now = Utc::now().timestamp();
    for attachment in &parsed.attachments {
        let pool = repo.pool();
        let blob = BlobRepo::put_and_register(&pool, blobs, &attachment.data, now).await?;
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
    repo.replace_attachments(record.id, &attachments).await?;
    let has_attachments = parsed.has_attachments();
    repo.set_parse_state(record.id, SANITIZER_VERSION, has_attachments)
        .await?;
    repo.set_newsletter_meta(record.id, NEWSLETTER_VERSION, &parsed.newsletter)
        .await?;
    record.sanitizer_version = SANITIZER_VERSION;
    record.has_attachments = has_attachments;
    record.list_id = parsed.newsletter.list_id.clone();
    record.list_name = parsed.newsletter.list_name.clone();
    record.unsub_https = parsed.newsletter.unsubscribe_https.clone();
    record.unsub_mailto = parsed.newsletter.unsubscribe_mailto.clone();
    record.unsub_one_click = parsed.newsletter.one_click;
    record.list_archive = parsed.newsletter.list_archive.clone();
    record.is_newsletter = parsed.newsletter.is_newsletter;
    record.newsletter_version = NEWSLETTER_VERSION;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct FolderCountView {
    pub total: i64,
    pub unread: i64,
}

/// Реальное число писем папки в локальной базе — для выбора всей папки и
/// отдельной от прогресса синхронизации статистики списка.
#[tauri::command]
pub async fn count_messages(
    mailbox_id: i64,
    state: State<'_, StorageState>,
) -> Result<FolderCountView, CommandError> {
    let repo = MessageRepo::new(state.pool.clone());
    let (total, unread) = repo.count_by_mailbox(mailbox_id).await?;
    Ok(FolderCountView { total, unread })
}

/// Перемещает все письма папки (серверная выборка, без ограничения 200).
#[tauri::command]
pub async fn move_mailbox_messages(
    mailbox_id: i64,
    target_role: String,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(mailbox_id, target = %target_role, "перемещение всех писем папки");
    sync_service(&state)
        .move_mailbox_messages(mailbox_id, &target_role)
        .await
        .map_err(Into::into)
}

#[derive(Debug, Serialize)]
pub struct RemoteImagesView {
    pub html: String,
    pub loaded: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Загружает внешние изображения письма только по явному запросу
/// пользователя, проверяя URL и заменяя их на data:URI внутри CSP.
#[tauri::command]
pub async fn load_remote_images(
    message_id: i64,
    state: State<'_, StorageState>,
) -> Result<RemoteImagesView, CommandError> {
    let repo = MessageRepo::new(state.pool.clone());
    let mut record = repo
        .get(message_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "письмо не найдено"))?;
    refresh_parsed_if_stale(&repo, &state.blobs, &mut record).await?;
    let body = repo.get_body(message_id).await?.unwrap_or_default();
    let attachments = repo.attachments_for_message(message_id).await?;
    let fragment = body
        .html_safe
        .ok_or_else(|| CommandError::new("invalid", "у письма нет HTML-представления"))?;
    let result = load_remote_images_core(&fragment, MAX_IMAGES_PER_MESSAGE)
        .await
        .map_err(CommandError::from)?;
    let sanitized = sanitize_html(&result.fragment, true);
    // Встроенные CID-картинки не должны пропадать после загрузки внешних:
    // подставляем их так же, как в `message_body`, уже после повторной санитизации.
    let cid_images = collect_cid_images(&state.blobs, &attachments);
    let inlined = inline_cid_images(&sanitized, &cid_images);
    Ok(RemoteImagesView {
        html: frame_document(&record.subject, &inlined),
        loaded: result.loaded,
        failed: result.failed,
        errors: result.errors,
    })
}

/// Пары (Content-ID, data:URI) для встроенных изображений, байты которых есть
/// в BlobStore. Используется и при первичном показе письма, и при загрузке
/// внешних изображений.
fn collect_cid_images(
    blobs: &BlobStore,
    attachments: &[AttachmentRecord],
) -> Vec<(String, String)> {
    let mut cid_images = Vec::new();
    for attachment in attachments {
        if !attachment.is_inline || !attachment.mime.starts_with("image/") {
            continue;
        }
        let Some(content_id) = attachment.content_id.as_deref() else {
            continue;
        };
        let Some(hash) = attachment.blob_sha256.as_deref() else {
            continue;
        };
        if let Ok(bytes) = blobs.get(hash) {
            cid_images.push((content_id.to_string(), data_uri(&attachment.mime, &bytes)));
        }
    }
    cid_images
}

/// Массово отмечает выбранные письма прочитанными (UID STORE на сервере,
/// затем локальное обновление только для подтверждённых порций).
#[tauri::command]
pub async fn mark_messages_seen(
    mailbox_id: i64,
    message_ids: Vec<i64>,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? == SyncBackend::GmailRest {
        return Ok(state.gmail.bulk_mark_read(&message_ids, true).await?);
    }
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(
        mailbox_id,
        count = message_ids.len(),
        "массовая отметка прочитанными"
    );
    sync_service(&state)
        .mark_messages_seen(mailbox_id, &message_ids)
        .await
        .map_err(Into::into)
}

/// Массово отмечает письма непрочитанными (только Gmail REST: метка `UNREAD`).
#[tauri::command]
pub async fn mark_messages_unread(
    mailbox_id: i64,
    message_ids: Vec<i64>,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? != SyncBackend::GmailRest {
        return Err(rustmail_core::error::CoreError::Unsupported(
            "отметка непрочитанными поддерживается только для Gmail",
        )
        .into());
    }
    Ok(state.gmail.bulk_mark_read(&message_ids, false).await?)
}

/// Отмечает прочитанными все непрочитанные письма папки.
#[tauri::command]
pub async fn mark_mailbox_seen(
    mailbox_id: i64,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? == SyncBackend::GmailRest {
        let ids = MessageRepo::new(state.pool.clone())
            .unread_ids_in_mailbox(mailbox_id)
            .await?;
        return Ok(state.gmail.bulk_mark_read(&ids, true).await?);
    }
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(mailbox_id, "отметка всех писем папки прочитанными");
    sync_service(&state)
        .mark_mailbox_seen(mailbox_id)
        .await
        .map_err(Into::into)
}

/// Перемещает выбранные письма в архив, спам или корзину на сервере и убирает
/// их из исходной папки локально только после успешного ответа сервера.
#[tauri::command]
pub async fn move_messages(
    mailbox_id: i64,
    message_ids: Vec<i64>,
    target_role: String,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? == SyncBackend::GmailRest {
        return match target_role.as_str() {
            "archive" => Ok(state.gmail.bulk_archive(&message_ids).await?),
            "spam" => Ok(state.gmail.bulk_spam(&message_ids).await?),
            "trash" => Ok(state.gmail.bulk_trash(&message_ids).await?),
            "inbox" => {
                let restored = state.gmail.bulk_restore(&message_ids).await?;
                Ok(BulkResult {
                    requested: restored.requested,
                    processed: restored.processed,
                    failed: restored.failed,
                    errors: restored.errors,
                })
            }
            _ => Err(rustmail_core::error::CoreError::Invalid(format!(
                "неизвестная целевая папка: {target_role}"
            ))
            .into()),
        };
    }
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(mailbox_id, count = message_ids.len(), target = %target_role, "массовое перемещение писем");
    sync_service(&state)
        .move_messages(mailbox_id, &message_ids, &target_role)
        .await
        .map_err(Into::into)
}

/// Возвращает выбранные письма из Spam или Trash во «Входящие» без дубликата:
/// для Gmail — `untrash`/`modify`, для IMAP — прежний MOVE по исходным папкам.
#[tauri::command]
pub async fn restore_from_trash(
    mailbox_id: i64,
    message_ids: Vec<i64>,
    state: State<'_, StorageState>,
) -> Result<RestoreResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? == SyncBackend::GmailRest {
        return Ok(state.gmail.bulk_restore(&message_ids).await?);
    }
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(
        mailbox_id,
        count = message_ids.len(),
        "восстановление писем из корзины"
    );
    sync_service(&state)
        .restore_from_trash(mailbox_id, &message_ids)
        .await
        .map_err(Into::into)
}

/// Безвозвратно удаляет выбранные письма из корзины: `\Deleted` + EXPUNGE на
/// сервере, локальные строки снимаются только после подтверждения сервера.
#[tauri::command]
pub async fn delete_forever(
    mailbox_id: i64,
    message_ids: Vec<i64>,
    state: State<'_, StorageState>,
) -> Result<BulkResult, CommandError> {
    if mailbox_backend(&state, mailbox_id).await? == SyncBackend::GmailRest {
        return Err(rustmail_core::error::CoreError::Unsupported(
            "безвозвратное удаление Gmail-писем не поддерживается (нужно полное разрешение Gmail)",
        )
        .into());
    }
    let _guard = acquire_sync_lock(&state)?;
    tracing::info!(
        mailbox_id,
        count = message_ids.len(),
        "безвозвратное удаление писем из корзины"
    );
    sync_service(&state)
        .delete_forever(mailbox_id, &message_ids)
        .await
        .map_err(Into::into)
}

/// В списке вложений показываются все обычные вложения; скрываются только
/// встроенные CID-картинки, которые уже отображены в теле письма.
fn is_listed_attachment(attachment: &AttachmentRecord) -> bool {
    rustmail_core::adapters::mime::is_regular_attachment(
        attachment.is_inline,
        attachment.content_id.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment(is_inline: bool, content_id: Option<&str>) -> AttachmentRecord {
        AttachmentRecord {
            id: 1,
            message_id: 1,
            part_path: "part-1".into(),
            filename: "file".into(),
            mime: "image/png".into(),
            size: 3,
            content_id: content_id.map(str::to_string),
            is_inline,
            blob_sha256: None,
        }
    }

    #[test]
    fn ordinary_and_cid_attachments_visibility() {
        assert!(is_listed_attachment(&attachment(false, None)));
        assert!(is_listed_attachment(&attachment(true, None)));
        assert!(!is_listed_attachment(&attachment(true, Some("logo@x"))));
        // Обычное вложение, сохранённое старой версией как inline+image с CID,
        // после обновления классификации приходит с is_inline=false.
        assert!(is_listed_attachment(&attachment(false, Some("photo@x"))));
    }
}
