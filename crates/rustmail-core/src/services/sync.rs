//! Синхронизация папки и аккаунта: IMAP FETCH → MIME-разбор → BlobStore + SQLite.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::adapters::files::{BlobRef, BlobStore};
use crate::adapters::mime::{parse_message, NEWSLETTER_VERSION, SANITIZER_VERSION};
use crate::adapters::sqlite::{
    AccountRecord, AccountRepo, BlobRepo, MailboxRecord, MailboxRepo, MessageRepo, NewAttachment,
    NewMailbox, NewMessage, StagedImapMessage,
};
use crate::domain::account::ImapSecurity;
use crate::domain::mailbox::{resolve_archive_index, MailboxRole};
use crate::domain::message::{Address, Flags};
use crate::domain::threading::thread_key;
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{
    DeleteRequest, FetchFlagsRequest, FetchOutcome, FetchRequest, ImapCredentials, ImapEndpoint,
    ImapFetch, ImapProbe, MoveRequest, StoreFlagsRequest, StoreSeenRequest,
};
use crate::ports::SecretStore;
use crate::services::notifications::{select_notifiable_keys, NewMailCandidate, NewMailNotifier};
use crate::services::sync_backend::{backend_for, SyncBackend};

const GMAIL_WRITE_UNSUPPORTED: &str =
    "Gmail подключён только для чтения; изменение писем требует отдельного разрешения";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageFailure {
    pub uid: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSummary {
    pub mailbox_id: i64,
    pub fetched: usize,
    pub stored: usize,
    pub duplicates: usize,
    pub deleted: usize,
    pub skipped_malformed: usize,
    /// Письма, которые не удалось обработать (размер, разбор). Курсор за них
    /// не продвинут, при следующей синхронизации они будут запрошены снова.
    pub failed: usize,
    pub failures: Vec<MessageFailure>,
    /// Ключи новых входящих писем для уведомления (в IPC не передаются).
    #[serde(skip)]
    pub new_inbox_keys: Vec<String>,
    pub uid_validity: u32,
    pub uid_next: u32,
    /// Сколько существующих писем получили обновлённые флаги с сервера.
    pub flags_updated: usize,
    pub total_count: i64,
    pub unread_count: i64,
}

/// Результат массовой операции над письмами.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkResult {
    pub requested: usize,
    pub processed: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Событие прогресса синхронизации всех папок аккаунта.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncProgress {
    pub account_id: String,
    pub mailbox_id: i64,
    pub mailbox_name: String,
    pub index: usize,
    pub total: usize,
    /// `started` | `done` | `error`
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSyncResult {
    pub mailbox_id: i64,
    pub mailbox_name: String,
    pub ok: bool,
    pub error: Option<String>,
    pub summary: Option<SyncSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSyncSummary {
    pub account_id: String,
    pub folders_total: usize,
    pub folders_succeeded: usize,
    pub folders_failed: usize,
    pub fetched: usize,
    pub stored: usize,
    pub failed_messages: usize,
    pub results: Vec<FolderSyncResult>,
}

pub struct SyncService {
    probe: Arc<dyn ImapProbe>,
    fetcher: Arc<dyn ImapFetch>,
    secrets: Arc<dyn SecretStore>,
    blobs: BlobStore,
    accounts: AccountRepo,
    mailboxes: MailboxRepo,
    messages: MessageRepo,
    notifications: Option<Arc<NewMailNotifier>>,
}

pub(crate) async fn put_blob_published(
    pool: &sqlx::SqlitePool,
    store: &BlobStore,
    data: Arc<Vec<u8>>,
    now: i64,
) -> CoreResult<BlobRef> {
    let repo = BlobRepo::new(pool.clone());
    let mut last_error = None;
    for _ in 0..3 {
        let store_for_put = store.clone();
        let data_for_put = Arc::clone(&data);
        let blob = tokio::task::spawn_blocking(move || store_for_put.put(&data_for_put))
            .await
            .map_err(|_| CoreError::Storage("задача записи блоба прервана".into()))??;
        match repo
            .register_published(store, &blob.sha256, blob.size as i64, now)
            .await
        {
            Ok(()) => return Ok(blob),
            Err(CoreError::BlobUnavailable(reason)) => last_error = Some(reason),
            Err(err) => return Err(err),
        }
    }
    Err(CoreError::BlobUnavailable(last_error.unwrap_or_default()))
}

impl SyncService {
    async fn require_imap_account(&self, account_id: &str) -> CoreResult<()> {
        let account = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        match backend_for(&account)? {
            SyncBackend::Imap => Ok(()),
            SyncBackend::GmailRest => Err(CoreError::Unsupported(GMAIL_WRITE_UNSUPPORTED)),
        }
    }
    pub fn new(
        probe: Arc<dyn ImapProbe>,
        fetcher: Arc<dyn ImapFetch>,
        secrets: Arc<dyn SecretStore>,
        blobs: BlobStore,
        accounts: AccountRepo,
        mailboxes: MailboxRepo,
        messages: MessageRepo,
    ) -> Self {
        Self {
            probe,
            fetcher,
            secrets,
            blobs,
            accounts,
            mailboxes,
            messages,
            notifications: None,
        }
    }

    /// Новое поколение сначала собирается порциями в SQLite. Старое поколение
    /// остаётся видимым до единственной транзакции замены вместе с курсором.
    async fn sync_changed_generation(
        &self,
        account_id: &str,
        mailbox: &MailboxRecord,
        endpoint: ImapEndpoint,
        credentials: ImapCredentials,
        first: FetchOutcome,
    ) -> CoreResult<SyncSummary> {
        let run_id = uuid::Uuid::now_v7().to_string();
        self.messages.begin_imap_stage(mailbox.id, &run_id).await?;
        let result = self
            .prepare_changed_generation(account_id, mailbox, endpoint, credentials, first, &run_id)
            .await;
        if result.is_err() && self.messages.clear_imap_stage(&run_id).await.is_err() {
            tracing::warn!(
                mailbox_id = mailbox.id,
                "не удалось очистить подготовку IMAP-папки"
            );
        }
        result
    }

    async fn prepare_changed_generation(
        &self,
        account_id: &str,
        mailbox: &MailboxRecord,
        endpoint: ImapEndpoint,
        credentials: ImapCredentials,
        first: FetchOutcome,
        run_id: &str,
    ) -> CoreResult<SyncSummary> {
        const BATCH: u32 = 16;
        let new_validity = first.uid_validity;
        let old_validity = mailbox
            .uid_validity
            .ok_or_else(|| CoreError::Integrity("нет прежнего поколения IMAP-папки".into()))?;
        if first.uid_next == 0 {
            return Err(CoreError::Protocol(
                "сервер не сообщил UIDNEXT для смены UIDVALIDITY".into(),
            ));
        }
        let snapshot_end = first.uid_next - 1;
        let now = Utc::now().timestamp();
        let mut fetched_count = 0usize;
        let mut index = self
            .fetcher
            .fetch_uid_index(FetchFlagsRequest {
                endpoint: endpoint.clone(),
                credentials: credentials.clone(),
                mailbox_remote_key: mailbox.remote_key.clone(),
            })
            .await?;
        if index.uid_validity != new_validity
            || index.uid_next < first.uid_next
            || index.uids.contains(&0)
        {
            return Err(CoreError::Protocol(
                "список UID нового поколения IMAP-папки некорректен".into(),
            ));
        }
        index.uids.sort_unstable();
        if index.uids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(CoreError::Protocol(
                "сервер повторил UID в списке папки".into(),
            ));
        }
        let known_uids: HashSet<u32> = index.uids.iter().copied().collect();
        index
            .uids
            .retain(|uid| *uid > BATCH && *uid <= snapshot_end);
        let mut ranges = vec![(1, BATCH.min(snapshot_end))];
        ranges.extend(
            index
                .uids
                .chunks(BATCH as usize)
                .map(|chunk| (*chunk.first().unwrap(), *chunk.last().unwrap())),
        );
        let mut first_page = Some(first);
        for (page_no, (start, end)) in ranges.into_iter().enumerate() {
            let current = if page_no == 0 {
                first_page.take().unwrap()
            } else {
                self.fetcher
                    .fetch_since(FetchRequest {
                        endpoint: endpoint.clone(),
                        credentials: credentials.clone(),
                        mailbox_remote_key: mailbox.remote_key.clone(),
                        known_uid_validity: Some(new_validity),
                        last_uid: None,
                        reset_batch_size: BATCH,
                        uid_range: Some((start, end)),
                    })
                    .await?
            };
            if current.uid_validity != new_validity
                || current.skipped != 0
                || !current.failures.is_empty()
            {
                return Err(CoreError::Protocol(
                    "новое поколение IMAP-папки получено не полностью".into(),
                ));
            }
            for fetched in &current.messages {
                if !known_uids.contains(&fetched.uid) {
                    continue;
                }
                if fetched.uid < start || fetched.uid > end {
                    return Err(CoreError::Protocol(
                        "сервер вернул UID вне запрошенной порции".into(),
                    ));
                }
                fetched_count += 1;
                let raw = Arc::new(fetched.raw.clone());
                let raw_for_parse = Arc::clone(&raw);
                let mut parsed = tokio::task::spawn_blocking(move || parse_message(&raw_for_parse))
                    .await
                    .map_err(|_| CoreError::Storage("задача разбора MIME прервана".into()))?
                    .map_err(|_| {
                        CoreError::Protocol(
                            "не удалось разобрать MIME нового поколения IMAP-папки".into(),
                        )
                    })?;
                let raw_blob =
                    put_blob_published(&self.messages.pool(), &self.blobs, raw, now).await?;
                let files = std::mem::take(&mut parsed.attachments);
                let mut attachments = Vec::with_capacity(files.len());
                for attachment in files {
                    let size = attachment.data.len() as i64;
                    let blob = put_blob_published(
                        &self.messages.pool(),
                        &self.blobs,
                        Arc::new(attachment.data),
                        now,
                    )
                    .await?;
                    attachments.push(NewAttachment {
                        part_path: attachment.part_path,
                        filename: attachment.filename,
                        mime: attachment.mime,
                        size,
                        content_id: attachment.content_id,
                        is_inline: attachment.is_inline,
                        blob_sha256: Some(blob.sha256),
                    });
                }
                let flags = flags_from_server(&fetched.flags);
                let message = NewMessage {
                    account_id: account_id.to_string(),
                    remote_uid: Some(i64::from(fetched.uid)),
                    remote_id: None,
                    uid_validity: Some(i64::from(new_validity)),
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
                    size: fetched.raw.len() as i64,
                    flags: i64::from(flags.bits()),
                    has_attachments: !attachments.is_empty() || parsed.has_attachments(),
                    has_remote_content: parsed.has_remote_content,
                    snippet: parsed.snippet.clone(),
                    blob_sha256: Some(raw_blob.sha256),
                    sanitizer_version: SANITIZER_VERSION,
                    newsletter: parsed.newsletter,
                    newsletter_version: NEWSLETTER_VERSION,
                    created_at: now,
                };
                self.messages
                    .stage_imap_message(
                        run_id,
                        mailbox.id,
                        &StagedImapMessage {
                            message,
                            html_safe: parsed.html_safe,
                            text_plain: parsed.text_plain,
                            attachments,
                            raw_blob_size: raw_blob.size as i64,
                        },
                    )
                    .await?;
            }
        }
        let (deleted, stored, total_count, unread_count) = self
            .messages
            .replace_imap_generation(
                run_id,
                account_id,
                mailbox.id,
                old_validity,
                i64::from(new_validity),
                i64::from(snapshot_end + 1),
                (snapshot_end > 0).then_some(i64::from(snapshot_end)),
                now,
            )
            .await?;
        tracing::info!(
            mailbox_id = mailbox.id,
            old_validity,
            new_validity,
            fetched = fetched_count,
            stored,
            deleted,
            "поколение IMAP-папки заменено"
        );
        Ok(SyncSummary {
            mailbox_id: mailbox.id,
            fetched: fetched_count,
            stored,
            duplicates: 0,
            deleted,
            skipped_malformed: 0,
            failed: 0,
            failures: Vec::new(),
            new_inbox_keys: Vec::new(),
            uid_validity: new_validity,
            uid_next: snapshot_end + 1,
            flags_updated: 0,
            total_count,
            unread_count,
        })
    }

    /// Подключает отправку уведомлений о новых входящих письмах для
    /// синхронизации, запущенной фоном или по IMAP IDLE.
    pub fn with_notifications(mut self, notifier: Arc<NewMailNotifier>) -> Self {
        self.notifications = Some(notifier);
        self
    }

    async fn connection_parts(
        &self,
        account: &AccountRecord,
    ) -> CoreResult<(ImapEndpoint, ImapCredentials)> {
        if backend_for(account)? != SyncBackend::Imap {
            return Err(CoreError::Unsupported(
                "аккаунт использует Gmail REST, а не IMAP",
            ));
        }
        if account.imap_host.is_none() || account.imap_port.is_none() {
            return Err(CoreError::Invalid("у аккаунта не задан IMAP-сервер".into()));
        }
        let endpoint = ImapEndpoint {
            host: account.imap_host.clone().unwrap_or_default(),
            port: account
                .imap_port
                .and_then(|p| u16::try_from(p).ok())
                .ok_or_else(|| CoreError::Invalid("некорректный порт IMAP".into()))?,
            security: account
                .imap_security
                .as_deref()
                .and_then(ImapSecurity::parse)
                .ok_or_else(|| CoreError::Invalid("неизвестный режим соединения".into()))?,
        };
        let secret_ref = account.password_secret_ref()?;
        let password = self
            .secrets
            .get(secret_ref)?
            .ok_or_else(|| CoreError::Secret("секрет аккаунта не найден".into()))?;
        Ok((
            endpoint,
            ImapCredentials {
                username: account.username.clone(),
                password,
            },
        ))
    }

    /// Получает новые письма выбранной папки. Повторный запуск безопасен:
    /// уже сохранённые UID пропускаются. Курсор папки фиксируется только
    /// после успешной обработки всех полученных писем.
    pub async fn sync_mailbox(&self, account_id: &str, mailbox_id: i64) -> CoreResult<SyncSummary> {
        let mailbox_started = Instant::now();
        let account = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .filter(|m| m.account_id == account_id)
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        let (endpoint, credentials) = self.connection_parts(&account).await?;
        let known_uid_validity = mailbox.uid_validity.and_then(|v| u32::try_from(v).ok());
        let last_uid = mailbox.last_uid.and_then(|v| u32::try_from(v).ok());

        let outcome = self
            .fetcher
            .fetch_since(FetchRequest {
                endpoint: endpoint.clone(),
                credentials: credentials.clone(),
                mailbox_remote_key: mailbox.remote_key.clone(),
                known_uid_validity,
                last_uid,
                reset_batch_size: 16,
                uid_range: None,
            })
            .await?;

        if outcome.uid_validity == 0 {
            return Err(CoreError::Protocol(
                "сервер сообщил некорректный UIDVALIDITY".into(),
            ));
        }

        let validity_changed =
            known_uid_validity.is_some_and(|known| known != outcome.uid_validity);
        if validity_changed {
            return self
                .sync_changed_generation(account_id, &mailbox, endpoint, credentials, outcome)
                .await;
        }
        let deleted = 0usize;

        let now = Utc::now().timestamp();
        let is_inbox = mailbox.role == MailboxRole::Inbox.as_str();
        let incremental = last_uid.is_some() && !validity_changed;
        let mut notification_candidates: Vec<NewMailCandidate> = Vec::new();
        let mut stored = 0usize;
        let mut duplicates = 0usize;
        let uid_validity_i64 = outcome.uid_validity as i64;
        let db_started = Instant::now();
        let mut parse_ms: u128 = 0;
        let mut blob_ms: u128 = 0;
        let mut slow_store_ms: u128 = 0;
        let mut failures: Vec<MessageFailure> = outcome
            .failures
            .iter()
            .map(|failure| MessageFailure {
                uid: failure.uid,
                reason: failure.reason.clone(),
            })
            .collect();
        let mut failed_uids: Vec<u32> =
            outcome.failures.iter().map(|failure| failure.uid).collect();
        if outcome.skipped > outcome.failures.len() {
            // Ответы FETCH, которые парсер не понял: UID неизвестен — курсор
            // не двигаем, но папку не роняем.
            failures.push(MessageFailure {
                uid: 0,
                reason: "часть ответов сервера не удалось разобрать".into(),
            });
            failed_uids.push(0);
        }

        for fetched in &outcome.messages {
            if failed_uids.contains(&fetched.uid) {
                // Сервер пометил этот UID как неудачный: не сохраняем его
                // и считаем письмо неуспешным, чтобы оно попало в повтор.
                continue;
            }
            let flags = flags_from_server(&fetched.flags);
            if let Some(existing) = self
                .messages
                .find_by_remote_uid(account_id, mailbox_id, uid_validity_i64, fetched.uid as i64)
                .await?
            {
                duplicates += 1;
                if existing.flags != flags.bits() as i64 {
                    self.messages
                        .update_flags(existing.id, flags.bits() as i64)
                        .await?;
                }
                continue;
            }
            let raw = Arc::new(fetched.raw.clone());
            let mut parsed = {
                let started = Instant::now();
                // Разбор MIME (base64, дезинфекция HTML) — тяжёлая CPU-работа;
                // выполняется в отдельном потоке, чтобы не блокировать воркеров
                // tokio и не задерживать задачи acquire пула SQLx.
                let raw_for_parse = Arc::clone(&raw);
                let result = tokio::task::spawn_blocking(move || parse_message(&raw_for_parse))
                    .await
                    .map_err(|_| CoreError::Storage("задача разбора MIME прервана".into()))?;
                parse_ms += started.elapsed().as_millis();
                match result {
                    Ok(parsed) => parsed,
                    Err(_) => {
                        failed_uids.push(fetched.uid);
                        failures.push(MessageFailure {
                            uid: fetched.uid,
                            reason: "не удалось разобрать MIME письма".into(),
                        });
                        continue;
                    }
                }
            };

            let raw_blob = {
                let started = Instant::now();
                let blobs = self.blobs.clone();
                let raw_for_blob = Arc::clone(&raw);
                let pool = self.messages.pool();
                // Запись блоба — блокирующий файловый I/O: тоже вне воркеров.
                // Публикация проверяет файл и снимает возможное намерение GC.
                let result = put_blob_published(&pool, &blobs, raw_for_blob, now).await?;
                blob_ms += started.elapsed().as_millis();
                result
            };
            // Письмо, перемещённое на сервере (архив/корзина), получает новый
            // UID и UIDVALIDITY папки назначения. Если локально оно уже есть
            // и привязано только к этой папке — узнаём его по блобу и
            // обновляем UID вместо создания дубликата.
            if let Some(existing) = self
                .messages
                .find_relocatable_imap_by_blob(account_id, mailbox_id, &raw_blob.sha256)
                .await?
            {
                self.messages
                    .update_remote_location(
                        existing.id,
                        mailbox_id,
                        fetched.uid as i64,
                        uid_validity_i64,
                        flags.bits() as i64,
                    )
                    .await?;
                duplicates += 1;
                continue;
            }
            let attachments = {
                let started = Instant::now();
                let blobs = self.blobs.clone();
                let files = std::mem::take(&mut parsed.attachments);
                let pool = self.messages.pool();
                let mut attachments = Vec::with_capacity(files.len());
                for attachment in &files {
                    let data = Arc::new(attachment.data.clone());
                    let blob = put_blob_published(&pool, &blobs, data, now).await?;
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
                blob_ms += started.elapsed().as_millis();
                attachments
            };

            let new_message = NewMessage {
                account_id: account_id.to_string(),
                remote_uid: Some(fetched.uid as i64),
                remote_id: None,
                uid_validity: Some(uid_validity_i64),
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
                size: fetched.raw.len() as i64,
                flags: flags.bits() as i64,
                // Вложения уже забраны из parsed; признак считается до take.
                has_attachments: !attachments.is_empty() || parsed.has_attachments(),
                has_remote_content: parsed.has_remote_content,
                snippet: parsed.snippet.clone(),
                blob_sha256: Some(raw_blob.sha256.clone()),
                sanitizer_version: SANITIZER_VERSION,
                newsletter: parsed.newsletter.clone(),
                newsletter_version: NEWSLETTER_VERSION,
                created_at: now,
            };
            let store_started = Instant::now();
            let record = self
                .messages
                .create_imap_with_blob(&new_message, Some(raw_blob.size as i64), mailbox_id)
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
            stored += 1;
            if is_inbox && incremental {
                notification_candidates.push(NewMailCandidate {
                    uid: fetched.uid,
                    seen: flags.contains(Flags::SEEN),
                    sent_at: DateTime::<Utc>::from_timestamp(parsed.date_ts.unwrap_or(now), 0)
                        .unwrap_or_else(Utc::now),
                });
            }
            let store_ms = store_started.elapsed().as_millis() as u64;
            slow_store_ms += store_ms as u128;
            if store_ms >= 100 {
                // Временная диагностика нагрузки на пул SQLx: какое письмо
                // держит соединение дольше 100 мс.
                tracing::warn!(
                    target: "rustmail::perf",
                    mailbox_id,
                    uid = fetched.uid,
                    store_ms,
                    size = fetched.raw.len(),
                    "медленная запись письма в БД"
                );
            }
        }
        // Локальная запись: разбор MIME/HTML и файловый I/O блобов вычитаются
        // из общего времени цикла.
        let database_update_ms = db_started
            .elapsed()
            .as_millis()
            .saturating_sub(parse_ms)
            .saturating_sub(blob_ms) as u64;

        // last_uid — наибольший UID, обработанный для текущего UIDVALIDITY.
        // Смена UIDVALIDITY обрабатывается отдельной транзакционной веткой.
        // Если среди писем есть неудачные, курсор останавливается перед первым
        // таким UID (или не двигается вовсе, если UID неизвестен): проблемное
        // письмо будет запрошено повторно, уже сохранённые пропустятся.
        let stall = failed_uids.contains(&0);
        let advance = if stall {
            None
        } else {
            match failed_uids.iter().filter(|uid| **uid > 0).min() {
                Some(first_failed) => Some(*first_failed as i64 - 1),
                None => outcome
                    .messages
                    .iter()
                    .map(|m| m.uid as i64)
                    .max()
                    .filter(|uid| *uid > 0),
            }
        };
        let new_last_uid = if validity_changed {
            advance.filter(|uid| *uid > 0)
        } else {
            match (mailbox.last_uid, advance) {
                (Some(prev), Some(next)) => Some(prev.max(next)),
                (Some(prev), None) => Some(prev),
                (None, next) => next.filter(|uid| *uid > 0),
            }
        };

        // uid_next — только значение UIDNEXT сервера из SELECT (0 = сервер не сообщил).
        let new_uid_next = (outcome.uid_next > 0).then_some(outcome.uid_next as i64);

        // Сверка флагов уже сохранённых писем с сервером: прочитанность могла
        // измениться в другом клиенте. Только в рамках явной синхронизации и
        // без повторной загрузки тел. Ошибка сверки не срывает приём новых писем.
        let flags_updated = match self
            .fetcher
            .fetch_flags(FetchFlagsRequest {
                endpoint: endpoint.clone(),
                credentials,
                mailbox_remote_key: mailbox.remote_key.clone(),
            })
            .await
        {
            Ok(remote) if !remote.is_empty() => {
                let local = self
                    .messages
                    .list_for_flag_sync(account_id, mailbox_id, uid_validity_i64)
                    .await?;
                let by_uid: HashMap<i64, (i64, i64)> = local
                    .into_iter()
                    .map(|(id, uid, flags)| (uid, (id, flags)))
                    .collect();
                let mut updates = Vec::new();
                for item in remote {
                    let Some((id, current)) = by_uid.get(&(i64::from(item.uid))) else {
                        continue;
                    };
                    let flags = i64::from(flags_from_server(&item.flags).bits());
                    if *current != flags {
                        updates.push((*id, flags));
                    }
                }
                self.messages.update_flags_bulk(&updates).await?
            }
            Ok(_) => 0,
            Err(_) => 0,
        };

        let (total_count, unread_count) = self.messages.count_by_mailbox(mailbox_id).await?;
        self.mailboxes
            .finish_sync(
                mailbox_id,
                Some(uid_validity_i64),
                new_uid_next,
                new_last_uid,
                Some(now),
                total_count,
                unread_count,
            )
            .await?;

        tracing::debug!(
            target: "rustmail::perf",
            mailbox_id,
            sync_mailbox_ms = mailbox_started.elapsed().as_millis() as u64,
            database_update_ms,
            mime_parse_ms = parse_ms as u64,
            blob_io_ms = blob_ms as u64,
            slow_store_ms,
            stored,
            fetched = outcome.messages.len(),
            "папка синхронизирована"
        );

        let now_dt = DateTime::<Utc>::from_timestamp(now, 0).unwrap_or_else(Utc::now);
        let new_inbox_keys = select_notifiable_keys(
            account_id,
            mailbox_id,
            outcome.uid_validity,
            is_inbox && incremental,
            &notification_candidates,
            now_dt,
        );

        Ok(SyncSummary {
            mailbox_id,
            fetched: outcome.messages.len(),
            stored,
            duplicates,
            deleted,
            skipped_malformed: outcome.skipped,
            failed: failures.len(),
            failures,
            new_inbox_keys,
            uid_validity: outcome.uid_validity,
            uid_next: outcome.uid_next,
            flags_updated,
            total_count,
            unread_count,
        })
    }

    /// Синхронизирует все папки аккаунта последовательно, не прерываясь на
    /// ошибке отдельной папки. Сначала обновляет список папок через LIST
    /// (существующие курсоры и счётчики сохраняются), затем инкрементально
    /// получает содержимое каждой папки, включая новые. Возвращает сводку по
    /// всем папкам.
    pub async fn sync_account(
        &self,
        account_id: &str,
        on_progress: impl FnMut(SyncProgress),
    ) -> CoreResult<AccountSyncSummary> {
        self.sync_account_inner(account_id, on_progress, false)
            .await
    }

    /// Синхронизация по инициативе фонового менеджера или IMAP IDLE:
    /// дополнительно отправляет уведомления о новых входящих письмах.
    pub async fn sync_account_notifying(
        &self,
        account_id: &str,
        on_progress: impl FnMut(SyncProgress),
    ) -> CoreResult<AccountSyncSummary> {
        self.sync_account_inner(account_id, on_progress, true).await
    }

    async fn sync_account_inner(
        &self,
        account_id: &str,
        mut on_progress: impl FnMut(SyncProgress),
        notify: bool,
    ) -> CoreResult<AccountSyncSummary> {
        let account = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        let (endpoint, credentials) = self.connection_parts(&account).await?;
        let discovery_started = Instant::now();
        for remote in self.probe.probe(&endpoint, &credentials).await? {
            self.mailboxes
                .upsert(&NewMailbox {
                    account_id: account.id.clone(),
                    remote_key: remote.remote_key,
                    name: remote.name,
                    role: remote.role.as_str().to_string(),
                    delimiter: remote.delimiter,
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
        let folder_discovery_ms = discovery_started.elapsed().as_millis() as u64;
        tracing::debug!(
            target: "rustmail::perf",
            account_id = %account.id,
            folder_discovery_ms,
            "список папок получен и сохранён (IMAP LIST + запись в БД)"
        );
        let mailboxes = self.mailboxes.list_by_account(&account.id).await?;
        let total = mailboxes.len();
        let account_sync_started = Instant::now();
        let mut results = Vec::with_capacity(total);
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        let mut total_fetched = 0usize;
        let mut total_stored = 0usize;
        let mut failed_messages = 0usize;

        for (idx, mailbox) in mailboxes.into_iter().enumerate() {
            on_progress(SyncProgress {
                account_id: account.id.clone(),
                mailbox_id: mailbox.id,
                mailbox_name: mailbox.name.clone(),
                index: idx + 1,
                total,
                state: "started".into(),
            });
            let folder_started = Instant::now();
            match self.sync_mailbox(account_id, mailbox.id).await {
                Ok(summary) => {
                    succeeded += 1;
                    total_fetched += summary.fetched;
                    total_stored += summary.stored;
                    failed_messages += summary.failed;
                    tracing::debug!(
                        target: "rustmail::perf",
                        account_id = %account.id,
                        mailbox_id = mailbox.id,
                        mailbox_sync_ms = folder_started.elapsed().as_millis() as u64,
                        ok = true,
                        "синхронизация папки завершена"
                    );
                    on_progress(SyncProgress {
                        account_id: account.id.clone(),
                        mailbox_id: mailbox.id,
                        mailbox_name: mailbox.name.clone(),
                        index: idx + 1,
                        total,
                        state: "done".into(),
                    });
                    results.push(FolderSyncResult {
                        mailbox_id: mailbox.id,
                        mailbox_name: mailbox.name,
                        ok: true,
                        error: None,
                        summary: Some(summary),
                    });
                }
                Err(err) => {
                    failed += 1;
                    tracing::debug!(
                        target: "rustmail::perf",
                        account_id = %account.id,
                        mailbox_id = mailbox.id,
                        mailbox_sync_ms = folder_started.elapsed().as_millis() as u64,
                        ok = false,
                        "синхронизация папки завершена с ошибкой"
                    );
                    on_progress(SyncProgress {
                        account_id: account.id.clone(),
                        mailbox_id: mailbox.id,
                        mailbox_name: mailbox.name.clone(),
                        index: idx + 1,
                        total,
                        state: "error".into(),
                    });
                    results.push(FolderSyncResult {
                        mailbox_id: mailbox.id,
                        mailbox_name: mailbox.name,
                        ok: false,
                        error: Some(err.to_string()),
                        summary: None,
                    });
                }
            }
        }

        tracing::info!(
            target: "rustmail::perf",
            account_id = %account.id,
            folder_discovery_ms,
            mailbox_sync_ms = account_sync_started.elapsed().as_millis() as u64,
            folders_total = total,
            folders_succeeded = succeeded,
            folders_failed = failed,
            stored = total_stored,
            "синхронизация аккаунта измерена"
        );

        if notify {
            if let Some(notifier) = &self.notifications {
                let keys: Vec<String> = results
                    .iter()
                    .filter_map(|folder| folder.summary.as_ref())
                    .flat_map(|summary| summary.new_inbox_keys.iter().cloned())
                    .collect();
                if !keys.is_empty() {
                    tracing::info!(
                        account_id = %account.id,
                        new_mail_count = keys.len(),
                        "обнаружены новые письма для уведомления"
                    );
                    notifier
                        .notify_if_new(&account.id, &account.email, &keys)
                        .await;
                }
            }
        }

        Ok(AccountSyncSummary {
            account_id: account.id,
            folders_total: total,
            folders_succeeded: succeeded,
            folders_failed: failed,
            fetched: total_fetched,
            stored: total_stored,
            failed_messages,
            results,
        })
    }

    /// Помечает письмо прочитанным: сначала `UID STORE +FLAGS.SILENT (\Seen)`
    /// на сервере, и только после успеха — локальный флаг. Если письмо уже
    /// прочитано, запрос на сервер не отправляется (`Ok(false)`).
    pub async fn mark_seen(&self, message_id: i64) -> CoreResult<bool> {
        let message = self
            .messages
            .get(message_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("письмо не найдено".into()))?;
        self.require_imap_account(&message.account_id).await?;
        let current = Flags::from_bits_truncate(message.flags as u32);
        if current.contains(Flags::SEEN) {
            return Ok(false);
        }
        let location = self
            .messages
            .imap_location(message_id)
            .await?
            .ok_or_else(|| {
                CoreError::Invalid("IMAP-расположение письма неизвестно; обновите папку".into())
            })?;
        let uid = u32::try_from(location.uid)
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| CoreError::Invalid("у письма нет IMAP UID".into()))?;
        let mailbox = self
            .mailboxes
            .get(location.mailbox_id)
            .await?
            .filter(|mailbox| {
                mailbox.account_id == message.account_id
                    && mailbox.uid_validity == Some(location.uid_validity)
            })
            .ok_or_else(|| {
                CoreError::NotFound("папка письма для установки флага не найдена".into())
            })?;
        let account = self
            .accounts
            .get(&message.account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if account.imap_host.is_none() || account.imap_port.is_none() {
            return Err(CoreError::Invalid("у аккаунта не задан IMAP-сервер".into()));
        }
        let endpoint = ImapEndpoint {
            host: account.imap_host.clone().unwrap_or_default(),
            port: account
                .imap_port
                .and_then(|p| u16::try_from(p).ok())
                .ok_or_else(|| CoreError::Invalid("некорректный порт IMAP".into()))?,
            security: account
                .imap_security
                .as_deref()
                .and_then(ImapSecurity::parse)
                .ok_or_else(|| CoreError::Invalid("неизвестный режим соединения".into()))?,
        };
        let secret_ref = account.password_secret_ref()?;
        let password = self
            .secrets
            .get(secret_ref)?
            .ok_or_else(|| CoreError::Secret("секрет аккаунта не найден".into()))?;
        self.fetcher
            .mark_seen(StoreSeenRequest {
                endpoint,
                credentials: ImapCredentials {
                    username: account.username.clone(),
                    password,
                },
                mailbox_remote_key: mailbox.remote_key.clone(),
                uid,
            })
            .await?;
        let updated = current | Flags::SEEN;
        self.messages
            .update_flags(message_id, updated.bits() as i64)
            .await?;
        self.refresh_mailbox_counts(mailbox.id).await?;
        Ok(true)
    }

    /// Пересчитывает total/unread папки из таблицы писем и записывает в
    /// `mailboxes`. Вызывается после успешного изменения флагов, чтобы счётчики
    /// папки не расходились с письмами между синхронизациями.
    async fn refresh_mailbox_counts(&self, mailbox_id: i64) -> CoreResult<()> {
        let (total, unread) = self.messages.count_by_mailbox(mailbox_id).await?;
        self.mailboxes
            .update_counts(mailbox_id, total, unread)
            .await?;
        Ok(())
    }

    async fn endpoint_for(&self, account_id: &str) -> CoreResult<(ImapEndpoint, ImapCredentials)> {
        let account = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if backend_for(&account)? != SyncBackend::Imap {
            return Err(CoreError::Unsupported(GMAIL_WRITE_UNSUPPORTED));
        }
        if account.imap_host.is_none() || account.imap_port.is_none() {
            return Err(CoreError::Invalid("у аккаунта не задан IMAP-сервер".into()));
        }
        let endpoint = ImapEndpoint {
            host: account.imap_host.clone().unwrap_or_default(),
            port: account
                .imap_port
                .and_then(|p| u16::try_from(p).ok())
                .ok_or_else(|| CoreError::Invalid("некорректный порт IMAP".into()))?,
            security: account
                .imap_security
                .as_deref()
                .and_then(ImapSecurity::parse)
                .ok_or_else(|| CoreError::Invalid("неизвестный режим соединения".into()))?,
        };
        let secret_ref = account.password_secret_ref()?;
        let password = self
            .secrets
            .get(secret_ref)?
            .ok_or_else(|| CoreError::Secret("секрет аккаунта не найден".into()))?;
        Ok((
            endpoint,
            ImapCredentials {
                username: account.username.clone(),
                password,
            },
        ))
    }

    /// Массово ставит `\Seen` указанным письмам папки. Сервер вызывается
    /// порциями по 100 UID; локальные флаги обновляются только для порций,
    /// которые сервер подтвердил. Частичная ошибка не отменяет остальные.
    pub async fn mark_messages_seen(
        &self,
        mailbox_id: i64,
        message_ids: &[i64],
    ) -> CoreResult<BulkResult> {
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        self.require_imap_account(&mailbox.account_id).await?;
        let mut errors = Vec::new();
        let mut eligible: Vec<(i64, i64, u32, i64)> = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_uids = HashSet::new();
        let mut unique_count = 0usize;
        for message_id in message_ids {
            if !seen_ids.insert(*message_id) {
                continue;
            }
            unique_count += 1;
            let Some(message) = self.messages.get(*message_id).await? else {
                errors.push(format!("письмо {message_id} не найдено"));
                continue;
            };
            let labels = self.messages.mailbox_ids_for_message(*message_id).await?;
            if !labels.contains(&mailbox_id) {
                errors.push(format!("письмо {message_id} не из выбранной папки"));
                continue;
            }
            let Some(location) = self.messages.imap_location(*message_id).await? else {
                errors.push("IMAP-расположение письма неизвестно; обновите папку".into());
                continue;
            };
            if location.mailbox_id != mailbox_id {
                errors.push("IMAP-расположение письма относится к другой папке".into());
                continue;
            }
            let Ok(uid) = u32::try_from(location.uid) else {
                errors.push("у письма нет IMAP UID".into());
                continue;
            };
            if Some(location.uid_validity) != mailbox.uid_validity {
                errors.push("UIDVALIDITY папки изменился, обновите папку".into());
                continue;
            }
            let current = Flags::from_bits_truncate(message.flags as u32);
            if current.contains(Flags::SEEN) {
                continue;
            }
            if !seen_uids.insert(uid) {
                continue;
            }
            eligible.push((
                *message_id,
                message.flags,
                uid,
                (current | Flags::SEEN).bits() as i64,
            ));
        }
        if eligible.is_empty() {
            return Ok(BulkResult {
                requested: unique_count,
                processed: 0,
                failed: 0,
                errors,
            });
        }
        let (endpoint, credentials) = self.endpoint_for(&mailbox.account_id).await?;
        let mut processed = 0usize;
        let mut failed = 0usize;
        for chunk in eligible.chunks(100) {
            let uids: Vec<u32> = chunk.iter().map(|(_, _, uid, _)| *uid).collect();
            match self
                .fetcher
                .mark_seen_many(StoreFlagsRequest {
                    endpoint: endpoint.clone(),
                    credentials: credentials.clone(),
                    mailbox_remote_key: mailbox.remote_key.clone(),
                    uids,
                })
                .await
            {
                Ok(()) => {
                    let updates: Vec<(i64, i64)> = chunk
                        .iter()
                        .map(|(id, _, _, flags)| (*id, *flags))
                        .collect();
                    self.messages.update_flags_bulk(&updates).await?;
                    processed += chunk.len();
                }
                Err(err) => {
                    failed += chunk.len();
                    errors.push(format!("сервер не подтвердил установку флага: {err}"));
                }
            }
        }
        if processed > 0 {
            self.refresh_mailbox_counts(mailbox_id).await?;
        }
        Ok(BulkResult {
            requested: unique_count,
            processed,
            failed,
            errors,
        })
    }

    /// Помечает прочитанными все письма папки. `requested` — число писем
    /// папки с IMAP UID, `processed` — сколько из них реально получили флаг.
    pub async fn mark_mailbox_seen(&self, mailbox_id: i64) -> CoreResult<BulkResult> {
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        self.require_imap_account(&mailbox.account_id).await?;
        let messages = self.messages.list_all_by_mailbox(mailbox_id).await?;
        let ids: Vec<i64> = messages
            .iter()
            .filter(|m| m.remote_uid.is_some_and(|uid| uid > 0))
            .map(|m| m.id)
            .collect();
        self.mark_messages_seen(mailbox_id, &ids).await
    }

    /// Перемещает письма в системную папку (`archive`, `trash` или `inbox`)
    /// на сервере. Локально письмо убирается из исходной папки только после
    /// успешного ответа сервера; безвозвратного удаления нет.
    pub async fn move_messages(
        &self,
        mailbox_id: i64,
        message_ids: &[i64],
        target_role: &str,
    ) -> CoreResult<BulkResult> {
        if !matches!(target_role, "archive" | "trash" | "inbox") {
            return Err(CoreError::Invalid(
                "поддерживается перемещение только в архив, корзину или входящие".into(),
            ));
        }
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        self.require_imap_account(&mailbox.account_id).await?;
        let account_mailboxes = self.mailboxes.list_by_account(&mailbox.account_id).await?;
        let target_index = if target_role == "archive" {
            let roles: Vec<MailboxRole> = account_mailboxes
                .iter()
                .map(|m| MailboxRole::parse(&m.role).unwrap_or(MailboxRole::Custom))
                .collect();
            let items: Vec<(MailboxRole, &str, Option<&str>)> = account_mailboxes
                .iter()
                .zip(roles.iter())
                .map(|(m, role)| (*role, m.name.as_str(), m.delimiter.as_deref()))
                .collect();
            resolve_archive_index(&items)
        } else {
            account_mailboxes.iter().position(|m| m.role == target_role)
        };
        let target = target_index
            .and_then(|index| account_mailboxes.into_iter().nth(index))
            .ok_or_else(|| {
                CoreError::NotFound(match target_role {
                    "archive" => "папка «Архив» не найдена на сервере — архивация недоступна. Обновите список папок в разделе «Аккаунты»".into(),
                    "inbox" => "папка «Входящие» не найдена на сервере — разархивация недоступна. Обновите список папок в разделе «Аккаунты»".into(),
                    _ => "папка «Корзина» не найдена в аккаунте".into(),
                })
            })?;
        if target.id == mailbox_id {
            return Err(CoreError::Invalid(
                "письма уже находятся в этой папке".into(),
            ));
        }
        let mut errors = Vec::new();
        let mut eligible: Vec<(i64, u32)> = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_uids = HashSet::new();
        let mut unique_count = 0usize;
        for message_id in message_ids {
            if !seen_ids.insert(*message_id) {
                continue;
            }
            unique_count += 1;
            let Some(_) = self.messages.get(*message_id).await? else {
                errors.push(format!("письмо {message_id} не найдено"));
                continue;
            };
            let labels = self.messages.mailbox_ids_for_message(*message_id).await?;
            if !labels.contains(&mailbox_id) {
                errors.push(format!("письмо {message_id} не из выбранной папки"));
                continue;
            }
            let Some(location) = self.messages.imap_location(*message_id).await? else {
                errors.push("IMAP-расположение письма неизвестно; обновите папку".into());
                continue;
            };
            if location.mailbox_id != mailbox_id {
                errors.push("IMAP-расположение письма относится к другой папке".into());
                continue;
            }
            let Ok(uid) = u32::try_from(location.uid) else {
                errors.push("у письма нет IMAP UID".into());
                continue;
            };
            if Some(location.uid_validity) != mailbox.uid_validity {
                errors.push("UIDVALIDITY папки изменился, обновите папку".into());
                continue;
            }
            if !seen_uids.insert(uid) {
                continue;
            }
            eligible.push((*message_id, uid));
        }
        if eligible.is_empty() {
            return Ok(BulkResult {
                requested: unique_count,
                processed: 0,
                failed: 0,
                errors,
            });
        }
        let (endpoint, credentials) = self.endpoint_for(&mailbox.account_id).await?;
        let mut processed = 0usize;
        let mut failed = 0usize;
        for chunk in eligible.chunks(100) {
            let uids: Vec<u32> = chunk.iter().map(|(_, uid)| *uid).collect();
            match self
                .fetcher
                .move_messages(MoveRequest {
                    endpoint: endpoint.clone(),
                    credentials: credentials.clone(),
                    mailbox_remote_key: mailbox.remote_key.clone(),
                    uids,
                    destination_remote_key: target.remote_key.clone(),
                })
                .await
            {
                Ok(()) => {
                    for (message_id, _) in chunk {
                        self.messages.clear_imap_location(*message_id).await?;
                        self.messages.remove_label(*message_id, mailbox_id).await?;
                        self.messages.add_label(*message_id, target.id).await?;
                    }
                    if target_role == "trash" {
                        for (message_id, _) in chunk {
                            if let Some(record) = self.messages.get(*message_id).await? {
                                if let Some(sha) = &record.blob_sha256 {
                                    self.messages
                                        .set_trash_origin(&mailbox.account_id, sha, mailbox_id)
                                        .await?;
                                }
                            }
                        }
                    }
                    processed += chunk.len();
                }
                Err(err) => {
                    failed += chunk.len();
                    errors.push(format!("сервер не подтвердил перемещение: {err}"));
                }
            }
        }
        if processed > 0 {
            self.refresh_mailbox_counts(mailbox_id).await?;
            self.refresh_mailbox_counts(target.id).await?;
        }
        Ok(BulkResult {
            requested: unique_count,
            processed,
            failed,
            errors,
        })
    }

    /// Перемещает в системную папку все письма папки (серверная выборка,
    /// пакетами, с дедупликацией UID и без загрузки тел писем).
    pub async fn move_mailbox_messages(
        &self,
        mailbox_id: i64,
        target_role: &str,
    ) -> CoreResult<BulkResult> {
        let mailbox = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        self.require_imap_account(&mailbox.account_id).await?;
        let messages = self.messages.list_all_by_mailbox(mailbox_id).await?;
        let ids: Vec<i64> = messages
            .iter()
            .filter(|m| m.remote_uid.is_some_and(|uid| uid > 0))
            .map(|m| m.id)
            .collect();
        self.move_messages(mailbox_id, &ids, target_role).await
    }

    /// Восстанавливает письма из корзины: IMAP MOVE в папку-источник (или
    /// «Входящие», если источник неизвестен), затем локальная метка. Метки
    /// кроме папок (прочитанность и др.) остаются в `messages.flags`.
    pub async fn restore_from_trash(
        &self,
        mailbox_id: i64,
        message_ids: &[i64],
    ) -> CoreResult<RestoreResult> {
        let (result, origin_map) = self
            .restore_or_delete(mailbox_id, message_ids, RestoreOrDelete::Restore)
            .await?;
        Ok(result.map_origins(&origin_map))
    }

    /// Постоянно удаляет письма из корзины: сервер обязан подтвердить
    /// `\Deleted` + EXPUNGE, локальные строки снимаются только после успеха.
    pub async fn delete_forever(
        &self,
        mailbox_id: i64,
        message_ids: &[i64],
    ) -> CoreResult<BulkResult> {
        let (result, _) = self
            .restore_or_delete(mailbox_id, message_ids, RestoreOrDelete::DeleteForever)
            .await?;
        Ok(result.bulk)
    }

    async fn restore_or_delete(
        &self,
        mailbox_id: i64,
        message_ids: &[i64],
        action: RestoreOrDelete,
    ) -> CoreResult<(RestoreOutcome, HashMap<i64, Option<i64>>)> {
        let trash = self
            .mailboxes
            .get(mailbox_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
        self.require_imap_account(&trash.account_id).await?;
        if trash.role != "trash" {
            return Err(CoreError::Invalid(
                "действие доступно только для корзины".into(),
            ));
        }
        let inbox = self
            .mailboxes
            .find_by_role(&trash.account_id, "inbox")
            .await?
            .ok_or_else(|| CoreError::NotFound("папка «Входящие» не найдена в аккаунте".into()))?;
        let mut errors = Vec::new();
        let mut eligible: Vec<(i64, u32, Option<i64>)> = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_uids = HashSet::new();
        let mut unique_count = 0usize;
        for message_id in message_ids {
            if !seen_ids.insert(*message_id) {
                continue;
            }
            unique_count += 1;
            let Some(message) = self.messages.get(*message_id).await? else {
                errors.push(format!("письмо {message_id} не найдено"));
                continue;
            };
            let labels = self.messages.mailbox_ids_for_message(*message_id).await?;
            if !labels.contains(&mailbox_id) {
                errors.push(format!("письмо {message_id} не из выбранной папки"));
                continue;
            }
            let Some(location) = self.messages.imap_location(*message_id).await? else {
                errors.push("IMAP-расположение письма неизвестно; обновите папку".into());
                continue;
            };
            if location.mailbox_id != mailbox_id {
                errors.push("IMAP-расположение письма относится к другой папке".into());
                continue;
            }
            let Ok(uid) = u32::try_from(location.uid) else {
                errors.push("у письма нет IMAP UID".into());
                continue;
            };
            if Some(location.uid_validity) != trash.uid_validity {
                errors.push("UIDVALIDITY папки изменился, обновите папку".into());
                continue;
            }
            let origin = match &action {
                RestoreOrDelete::Restore => {
                    let mut source = None;
                    if let Some(sha) = &message.blob_sha256 {
                        source = self.messages.trash_origin(&trash.account_id, sha).await?;
                    }
                    // Папка-источник могла быть удалена — тогда «Входящие».
                    let origin = match source {
                        Some(id) if id != mailbox_id => match self.mailboxes.get(id).await? {
                            Some(mb) if mb.account_id == trash.account_id => Some(id),
                            _ => None,
                        },
                        _ => None,
                    };
                    Some(origin.unwrap_or(inbox.id))
                }
                RestoreOrDelete::DeleteForever => None,
            };
            if !seen_uids.insert(uid) {
                continue;
            }
            eligible.push((*message_id, uid, origin));
        }
        if eligible.is_empty() {
            return Ok((
                RestoreOutcome {
                    bulk: BulkResult {
                        requested: unique_count,
                        processed: 0,
                        failed: 0,
                        errors,
                    },
                    fell_back_to_inbox: false,
                    inbox_id: inbox.id,
                },
                HashMap::new(),
            ));
        }
        let (endpoint, credentials) = self.endpoint_for(&trash.account_id).await?;
        let mut processed = 0usize;
        let mut failed = 0usize;
        let mut fell_back_to_inbox = false;
        let mut origin_map: HashMap<i64, Option<i64>> = HashMap::new();
        for chunk in eligible.chunks(100) {
            let outcome = match &action {
                RestoreOrDelete::Restore => {
                    // В одной порции могут быть письма с разными целями —
                    // группируем по destination.
                    let mut by_dest: HashMap<i64, Vec<u32>> = HashMap::new();
                    for (_, uid, dest) in chunk {
                        by_dest
                            .entry(dest.unwrap_or(inbox.id))
                            .or_default()
                            .push(*uid);
                    }
                    let mut result = Ok(());
                    for (dest, uids) in by_dest {
                        let dest_mb = self
                            .mailboxes
                            .get(dest)
                            .await?
                            .ok_or_else(|| CoreError::NotFound("папка не найдена".into()))?;
                        let r = self
                            .fetcher
                            .move_messages(MoveRequest {
                                endpoint: endpoint.clone(),
                                credentials: credentials.clone(),
                                mailbox_remote_key: trash.remote_key.clone(),
                                uids,
                                destination_remote_key: dest_mb.remote_key.clone(),
                            })
                            .await;
                        if let Err(err) = r {
                            result = Err(err);
                            break;
                        }
                    }
                    result
                }
                RestoreOrDelete::DeleteForever => {
                    self.fetcher
                        .delete_messages(DeleteRequest {
                            endpoint: endpoint.clone(),
                            credentials: credentials.clone(),
                            mailbox_remote_key: trash.remote_key.clone(),
                            uids: chunk.iter().map(|(_, uid, _)| *uid).collect(),
                        })
                        .await
                }
            };
            match outcome {
                Ok(()) => {
                    for (message_id, _, dest) in chunk {
                        match &action {
                            RestoreOrDelete::Restore => {
                                let dest = dest.unwrap_or(inbox.id);
                                self.messages.clear_imap_location(*message_id).await?;
                                origin_map.insert(*message_id, Some(dest));
                                if dest == inbox.id {
                                    fell_back_to_inbox = true;
                                }
                                self.messages.remove_label(*message_id, mailbox_id).await?;
                                self.messages.add_label(*message_id, dest).await?;
                                if let Some(record) = self.messages.get(*message_id).await? {
                                    if let Some(sha) = &record.blob_sha256 {
                                        self.messages
                                            .clear_trash_origin(&trash.account_id, sha)
                                            .await?;
                                    }
                                }
                            }
                            RestoreOrDelete::DeleteForever => {
                                // Сервер подтвердил EXPUNGE — снимаем локальные
                                // строки; блобы переживут до очередного GC.
                                self.messages.delete(*message_id).await?;
                            }
                        }
                    }
                    processed += chunk.len();
                }
                Err(err) => {
                    failed += chunk.len();
                    errors.push(format!("сервер не подтвердил операцию: {err}"));
                }
            }
        }
        if processed > 0 {
            self.refresh_mailbox_counts(mailbox_id).await?;
            match &action {
                RestoreOrDelete::Restore => {
                    let touched: HashSet<i64> = origin_map.values().filter_map(|v| *v).collect();
                    for dest in touched {
                        self.refresh_mailbox_counts(dest).await?;
                    }
                }
                RestoreOrDelete::DeleteForever => {}
            }
        }
        Ok((
            RestoreOutcome {
                bulk: BulkResult {
                    requested: unique_count,
                    processed,
                    failed,
                    errors,
                },
                fell_back_to_inbox,
                inbox_id: inbox.id,
            },
            origin_map,
        ))
    }
}

/// Действие над письмами корзины.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreOrDelete {
    Restore,
    DeleteForever,
}

/// Куда вернулось одно письмо при восстановлении из корзины.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredMessage {
    pub message_id: i64,
    /// Папка назначения (исходная или «Входящие»).
    pub mailbox_id: i64,
    /// Вернулось во «Входящие», потому что исходная папка неизвестна.
    pub fell_back_to_inbox: bool,
}

/// Результат восстановления: массовый итог, флаг «часть вернулась во Входящие,
/// потому что источник неизвестен» и карта «письмо → папка назначения» для
/// успешно восстановленных писем.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub requested: usize,
    pub processed: usize,
    pub failed: usize,
    pub errors: Vec<String>,
    pub fell_back_to_inbox: bool,
    pub restored: Vec<RestoredMessage>,
}

struct RestoreOutcome {
    bulk: BulkResult,
    fell_back_to_inbox: bool,
    inbox_id: i64,
}

impl RestoreOutcome {
    fn map_origins(self, origin_map: &HashMap<i64, Option<i64>>) -> RestoreResult {
        let mut restored: Vec<RestoredMessage> = origin_map
            .iter()
            .filter_map(|(message_id, dest)| {
                let dest = (*dest)?;
                Some(RestoredMessage {
                    message_id: *message_id,
                    mailbox_id: dest,
                    fell_back_to_inbox: dest == self.inbox_id,
                })
            })
            .collect();
        restored.sort_by_key(|item| item.message_id);
        RestoreResult {
            requested: self.bulk.requested,
            processed: self.bulk.processed,
            failed: self.bulk.failed,
            errors: self.bulk.errors,
            fell_back_to_inbox: self.fell_back_to_inbox,
            restored,
        }
    }
}

fn flags_from_server(flags: &[String]) -> Flags {
    let mut result = Flags::empty();
    for flag in flags {
        let lower = flag.trim_start_matches('\\').to_ascii_lowercase();
        match lower.as_str() {
            "seen" => result |= Flags::SEEN,
            "answered" => result |= Flags::ANSWERED,
            "flagged" => result |= Flags::FLAGGED,
            "draft" => result |= Flags::DRAFT,
            "deleted" => result |= Flags::DELETED,
            _ => {}
        }
    }
    result
}

pub(crate) fn format_address(address: &Address) -> String {
    if address.email.is_empty() {
        return address.name.clone().unwrap_or_default();
    }
    match &address.name {
        Some(name) if !name.is_empty() => format!("{name} <{}>", address.email),
        _ => address.email.clone(),
    }
}

pub(crate) fn format_addresses(addresses: &[Address]) -> String {
    addresses
        .iter()
        .map(format_address)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_server_flags() {
        let flags = flags_from_server(&["seen".into(), "flagged".into()]);
        assert!(flags.contains(Flags::SEEN));
        assert!(flags.contains(Flags::FLAGGED));
        assert!(!flags.contains(Flags::DELETED));
    }

    #[test]
    fn formats_addresses() {
        let a = Address {
            name: Some("Alice".into()),
            email: "a@example.com".into(),
        };
        assert_eq!(format_address(&a), "Alice <a@example.com>");
    }
}
