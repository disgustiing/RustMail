//! Gmail REST write-операции: отправка писем и серверные черновики
//! (`messages.send`, `drafts.create/get/update/delete`).
//!
//! Использует `TokenManager` (`GmailTokens`) и подтверждённое разрешение
//! `gmail.modify`, хранимое в SQLite. Локальный черновик остаётся источником
//! истины; серверный draft ID хранится в `drafts.remote_key`.

use std::sync::Arc;

use crate::adapters::files::BlobStore;
use crate::adapters::smtp::build_gmail_mime;
use crate::adapters::sqlite::{AccountRecord, AccountRepo, DraftRepo, MailboxRepo, MessageRepo};
use crate::domain::draft::{normalize_message_id, BodyFormat, Draft};
use crate::domain::message::{Address, Flags};
use crate::error::{CoreError, CoreResult, GmailFailure, OAuthError};
use crate::ports::mail::{MailRecipient, OutboundAttachment, OutboundMail};
use crate::services::drafts::DraftSyncState;
use crate::services::gmail::{
    GmailApiError, GmailDraftRef, GmailMessageMeta, GmailTokens, GmailWriteBackend, GmailWriteError,
};
use crate::services::mail_send::{
    new_message_id, validate_content, OutgoingInput, SendReport, SentCopy,
};
use crate::services::sync::{BulkResult, RestoreResult, RestoredMessage};
use crate::services::sync_backend::{backend_for, SyncBackend};

/// Лимит письма Gmail (RFC 822 после сборки MIME).
pub const GMAIL_MAX_MESSAGE_BYTES: usize = 25 * 1024 * 1024;
/// Лимит base64url-представления `raw` в Gmail API.
pub const GMAIL_MAX_RAW_ENCODED_BYTES: usize = 35_359_440;
const DEDUP_MAX_PAGES: usize = 3;

pub struct GmailWriteService {
    backend: Arc<dyn GmailWriteBackend>,
    tokens: Arc<dyn GmailTokens>,
    accounts: AccountRepo,
    drafts: Arc<dyn DraftRepo>,
    blobs: BlobStore,
    messages: MessageRepo,
    mailboxes: MailboxRepo,
    /// Сериализует операции с черновиками: проверка `remote_key` и создание
    /// не расходятся при параллельном автосохранении.
    draft_lock: tokio::sync::Mutex<()>,
}

impl GmailWriteService {
    pub fn new(
        backend: Arc<dyn GmailWriteBackend>,
        tokens: Arc<dyn GmailTokens>,
        accounts: AccountRepo,
        drafts: Arc<dyn DraftRepo>,
        blobs: BlobStore,
        messages: MessageRepo,
        mailboxes: MailboxRepo,
    ) -> Self {
        Self {
            backend,
            tokens,
            accounts,
            drafts,
            blobs,
            messages,
            mailboxes,
            draft_lock: tokio::sync::Mutex::new(()),
        }
    }

    async fn account(&self, account_id: &str) -> CoreResult<AccountRecord> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if backend_for(&record)? != SyncBackend::GmailRest {
            return Err(CoreError::Unsupported("аккаунт не использует Gmail REST"));
        }
        Ok(record)
    }

    /// Gmail write разрешён только при подтверждённом `gmail.modify`.
    async fn writable_account(&self, account_id: &str) -> CoreResult<AccountRecord> {
        let record = self.account(account_id).await?;
        if !matches!(
            self.accounts.gmail_permission(account_id).await?,
            crate::domain::account::GmailPermission::ReadWrite
        ) {
            return Err(CoreError::OAuth(OAuthError::GmailWriteScopeRequired));
        }
        Ok(record)
    }

    async fn map_write_error(&self, account_id: &str, err: GmailWriteError) -> CoreError {
        match err {
            GmailWriteError::Api(GmailApiError::Unauthorized) => {
                self.tokens.clear_account(account_id);
                CoreError::OAuth(OAuthError::ReauthRequired)
            }
            GmailWriteError::Api(api) => match api {
                GmailApiError::ScopeRequired => CoreError::OAuth(OAuthError::GmailScopeRequired),
                GmailApiError::NotFound => CoreError::NotFound("ресурс Gmail не найден".into()),
                GmailApiError::Unavailable => CoreError::GmailApi(GmailFailure::Unavailable),
                GmailApiError::Protocol => {
                    CoreError::Protocol("некорректный ответ Gmail API".into())
                }
                GmailApiError::ApiDisabled => CoreError::GmailApi(GmailFailure::ApiDisabled),
                GmailApiError::DomainPolicy => CoreError::GmailApi(GmailFailure::DomainPolicy),
                GmailApiError::DailyLimit => CoreError::GmailApi(GmailFailure::DailyLimit),
                GmailApiError::RateLimit => CoreError::GmailApi(GmailFailure::RateLimit),
                GmailApiError::AccessDenied => CoreError::GmailApi(GmailFailure::AccessDenied),
                GmailApiError::Unauthorized => unreachable!("обработано выше"),
            },
            GmailWriteError::Indeterminate => CoreError::GmailApi(GmailFailure::Unavailable),
        }
    }

    /// Отправка через `messages.send`. Результат не повторяется автоматически;
    /// при потерянном ответе возвращается `SendReport::Indeterminate`.
    pub async fn send(&self, input: &OutgoingInput) -> CoreResult<SendReport> {
        let account = self.writable_account(&input.account_id).await?;
        let base = validate_content(input)?;
        if !input
            .from_email
            .trim()
            .eq_ignore_ascii_case(account.email.trim())
        {
            return Err(CoreError::Invalid(
                "адрес отправителя не совпадает с Gmail-аккаунтом".into(),
            ));
        }
        let message_id = new_message_id();
        let mut mail = OutboundMail {
            message_id: message_id.clone(),
            ..base
        };
        mail.attachments
            .extend(self.forward_attachments(input).await?);
        let raw = build_gmail_mime(&mail)?;
        let encoded = encode_raw(&raw)?;
        let thread_id = self.resolve_thread_id(input).await?;
        let token = self.tokens.access_token(&input.account_id).await?;
        match self
            .backend
            .send_message(&token, &encoded, thread_id.as_deref())
            .await
        {
            Ok(remote_id) => {
                tracing::info!(
                    account_id = %input.account_id,
                    remote_message_id = %remote_id,
                    "Gmail API подтвердил отправку письма"
                );
                Ok(SendReport::Sent {
                    message_id,
                    copy: SentCopy::Saved,
                })
            }
            Err(GmailWriteError::Indeterminate) => {
                tracing::warn!(
                    account_id = %input.account_id,
                    "результат messages.send не определён; повторная отправка не выполняется"
                );
                Ok(SendReport::Indeterminate {
                    message_id,
                    detail: "Google не подтвердил результат отправки. Письмо могло уйти — проверьте «Отправленные» перед повторной отправкой.".into(),
                })
            }
            Err(err) => Err(self.map_write_error(&input.account_id, err).await),
        }
    }

    /// Определяет `threadId` исходного письма для ответа в существующую ветку.
    async fn resolve_thread_id(&self, input: &OutgoingInput) -> CoreResult<Option<String>> {
        let Some(source_id) = input.reply_to_message_id else {
            return Ok(None);
        };
        let source = self.source_message(source_id, &input.account_id).await?;
        let Some(remote_id) = source.remote_id else {
            return Ok(None);
        };
        let token = self.tokens.access_token(&input.account_id).await?;
        match self.backend.get_message_meta(&token, &remote_id).await {
            Ok(meta) => Ok(meta.thread_id),
            Err(GmailWriteError::Api(GmailApiError::NotFound)) => Ok(None),
            Err(err) => Err(self.map_write_error(&input.account_id, err).await),
        }
    }

    /// Вложения пересылаемого письма (кроме inline-частей с Content-ID).
    async fn forward_attachments(
        &self,
        input: &OutgoingInput,
    ) -> CoreResult<Vec<OutboundAttachment>> {
        let Some(source_id) = input.forward_message_id else {
            return Ok(Vec::new());
        };
        self.source_message(source_id, &input.account_id).await?;
        let mut out = Vec::new();
        for attachment in self.messages.attachments_for_message(source_id).await? {
            if attachment.is_inline {
                continue;
            }
            let Some(sha) = attachment.blob_sha256 else {
                continue;
            };
            let content = self.blobs.get(&sha)?;
            if content.is_empty() && attachment.size > 0 {
                return Err(CoreError::Invalid(format!(
                    "файл вложения недоступен: {}",
                    attachment.filename
                )));
            }
            out.push(OutboundAttachment {
                file_name: attachment.filename,
                mime_type: attachment.mime,
                content,
            });
        }
        Ok(out)
    }

    async fn source_message(
        &self,
        message_id: i64,
        account_id: &str,
    ) -> CoreResult<crate::adapters::sqlite::MessageRecord> {
        let message = self
            .messages
            .get(message_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("письмо не найдено".into()))?;
        if message.account_id != account_id {
            return Err(CoreError::Invalid(
                "письмо принадлежит другому аккаунту".into(),
            ));
        }
        Ok(message)
    }

    /// Создаёт или обновляет серверный черновик и сохраняет его draft ID.
    pub async fn sync_draft(&self, draft_id: &str) -> CoreResult<DraftSyncState> {
        let _guard = self.draft_lock.lock().await;
        let draft = self
            .drafts
            .get(draft_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))?;
        self.writable_account(&draft.account_id).await?;
        let token = self.tokens.access_token(&draft.account_id).await?;
        let raw = self.build_draft_raw(&draft).await?;
        let encoded = encode_raw(&raw)?;
        let thread_id = self.resolve_draft_thread_id(&draft).await?;

        if let Some(remote_id) = draft.remote_key.clone() {
            match self
                .backend
                .update_draft(&token, &remote_id, &encoded, thread_id.as_deref())
                .await
            {
                Ok(updated) => {
                    self.drafts
                        .mark_synced(draft_id, None, None, &updated.id)
                        .await?;
                    return Ok(DraftSyncState::Synced);
                }
                Err(GmailWriteError::Api(GmailApiError::NotFound)) => {
                    tracing::info!(
                        draft_id,
                        "серверный черновик Gmail не найден; создаётся заново"
                    );
                }
                Err(GmailWriteError::Indeterminate) => {
                    return self
                        .draft_failed(
                            draft_id,
                            "Google не подтвердил обновление черновика. Изменения сохранены локально; повторите сохранение позже.".into(),
                        )
                        .await;
                }
                Err(err) => {
                    let mapped = self.map_write_error(&draft.account_id, err).await;
                    if matches!(mapped, CoreError::OAuth(_)) {
                        return Err(mapped);
                    }
                    return self.draft_failed(draft_id, mapped.to_string()).await;
                }
            }
        }

        // Создание неидемпотентно: перед ним ищем серверный черновик с тем же
        // Message-ID (повтор после потерянного ответа или сбой записи ID).
        if let Some(existing_id) = self.find_remote_draft(&token, &draft.message_id).await? {
            match self
                .backend
                .update_draft(&token, &existing_id, &encoded, thread_id.as_deref())
                .await
            {
                Ok(updated) => {
                    self.drafts
                        .mark_synced(draft_id, None, None, &updated.id)
                        .await?;
                    return Ok(DraftSyncState::Synced);
                }
                Err(err) => return self.handle_draft_write_error(&draft, err).await,
            }
        }
        match self
            .backend
            .create_draft(&token, &encoded, thread_id.as_deref())
            .await
        {
            Ok(created) => {
                self.drafts
                    .mark_synced(draft_id, None, None, &created.id)
                    .await?;
                Ok(DraftSyncState::Synced)
            }
            Err(err) => self.handle_draft_write_error(&draft, err).await,
        }
    }

    async fn handle_draft_write_error(
        &self,
        draft: &Draft,
        err: GmailWriteError,
    ) -> CoreResult<DraftSyncState> {
        match err {
            GmailWriteError::Indeterminate => {
                self.draft_failed(
                    &draft.id,
                    "Google не подтвердил создание черновика. Черновик сохранён локально; повторная попытка не создаст дубликат.".into(),
                )
                .await
            }
            other => {
                let mapped = self.map_write_error(&draft.account_id, other).await;
                if matches!(mapped, CoreError::OAuth(_)) {
                    return Err(mapped);
                }
                self.draft_failed(&draft.id, mapped.to_string()).await
            }
        }
    }

    async fn draft_failed(&self, draft_id: &str, reason: String) -> CoreResult<DraftSyncState> {
        self.drafts.set_sync_error(draft_id, Some(&reason)).await?;
        Ok(DraftSyncState::Failed { reason })
    }

    /// Удаляет серверный черновик (если он есть), затем локальный.
    pub async fn delete_draft(&self, draft_id: &str) -> CoreResult<()> {
        let _guard = self.draft_lock.lock().await;
        let draft = self
            .drafts
            .get(draft_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))?;
        if let Some(remote_id) = draft.remote_key.clone() {
            let record = self.account(&draft.account_id).await?;
            if backend_for(&record)? == SyncBackend::GmailRest {
                // Серверный черновик нельзя удалить без `gmail.modify`; иначе
                // локальная копия исчезла бы, а серверная осталась сиротой.
                self.writable_account(&draft.account_id).await?;
                let token = self.tokens.access_token(&draft.account_id).await?;
                match self.backend.delete_draft(&token, &remote_id).await {
                    Ok(()) | Err(GmailWriteError::Api(GmailApiError::NotFound)) => {}
                    Err(err) => {
                        return Err(self.map_write_error(&draft.account_id, err).await);
                    }
                }
            }
        }
        self.drafts.delete(draft_id).await
    }

    /// Получает серверный черновик из Gmail (`drafts.get`).
    pub async fn get_remote_draft(
        &self,
        account_id: &str,
        remote_draft_id: &str,
    ) -> CoreResult<GmailDraftRef> {
        self.writable_account(account_id).await?;
        let token = self.tokens.access_token(account_id).await?;
        match self.backend.get_draft(&token, remote_draft_id, false).await {
            Ok(draft) => Ok(draft),
            Err(GmailWriteError::Api(GmailApiError::NotFound)) => {
                Err(CoreError::NotFound("черновик Gmail не найден".into()))
            }
            Err(err) => Err(self.map_write_error(account_id, err).await),
        }
    }

    async fn find_remote_draft(&self, token: &str, message_id: &str) -> CoreResult<Option<String>> {
        let bare = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        if bare.is_empty() {
            return Ok(None);
        }
        let query = format!("rfc822msgid:{bare}");
        let mut page: Option<String> = None;
        for _ in 0..DEDUP_MAX_PAGES {
            let list = match self
                .backend
                .list_drafts(token, Some(&query), page.as_deref())
                .await
            {
                Ok(list) => list,
                Err(GmailWriteError::Indeterminate) => {
                    return Err(CoreError::GmailApi(GmailFailure::Unavailable))
                }
                Err(GmailWriteError::Api(GmailApiError::Unauthorized)) => {
                    return Err(CoreError::OAuth(OAuthError::ReauthRequired))
                }
                Err(_) => return Ok(None),
            };
            for id in list.draft_ids {
                match self.backend.get_draft(token, &id, true).await {
                    Ok(found) => {
                        let matches = found
                            .raw
                            .as_deref()
                            .and_then(extract_message_id)
                            .zip(normalize_message_id(message_id))
                            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(&b));
                        if matches {
                            return Ok(Some(found.id));
                        }
                    }
                    Err(GmailWriteError::Api(GmailApiError::NotFound)) => continue,
                    Err(_) => continue,
                }
            }
            match list.next_page_token {
                Some(next) if !next.is_empty() => page = Some(next),
                _ => break,
            }
        }
        Ok(None)
    }

    async fn build_draft_raw(&self, draft: &Draft) -> CoreResult<Vec<u8>> {
        let account = self
            .accounts
            .get(&draft.account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        let attachments = self.draft_attachments(draft.id.as_str()).await?;
        let (text, html) = match draft.body_format {
            BodyFormat::Html => (
                Some(html_to_text(&draft.body)),
                draft.body_html.clone().or_else(|| Some(draft.body.clone())),
            ),
            BodyFormat::Text => (Some(draft.body.clone()), None),
        };
        let mail = OutboundMail {
            from_name: account.display_name.clone(),
            from_email: account.email.clone(),
            to: to_recipients(&draft.to),
            cc: to_recipients(&draft.cc),
            bcc: to_recipients(&draft.bcc),
            subject: draft.subject.clone(),
            text,
            html,
            attachments,
            message_id: draft.message_id.clone(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
        };
        build_gmail_mime(&mail)
    }

    /// Для ответного черновика находит исходное письмо в локальной базе по
    /// `In-Reply-To` и берёт `threadId` из Gmail: без него `drafts.create/update`
    /// создаёт отдельную ветку.
    async fn resolve_draft_thread_id(&self, draft: &Draft) -> CoreResult<Option<String>> {
        let Some(in_reply_to) = draft.in_reply_to.as_deref() else {
            return Ok(None);
        };
        let Some(source) = self
            .messages
            .find_by_rfc_message_id(&draft.account_id, in_reply_to)
            .await?
        else {
            return Ok(None);
        };
        let Some(remote_id) = source.remote_id else {
            return Ok(None);
        };
        let token = self.tokens.access_token(&draft.account_id).await?;
        match self.backend.get_message_meta(&token, &remote_id).await {
            Ok(meta) => Ok(meta.thread_id),
            Err(GmailWriteError::Api(GmailApiError::NotFound)) => Ok(None),
            Err(err) => Err(self.map_write_error(&draft.account_id, err).await),
        }
    }

    async fn draft_attachments(&self, draft_id: &str) -> CoreResult<Vec<OutboundAttachment>> {
        let mut out = Vec::new();
        for attachment in self.drafts.list_attachments(draft_id).await? {
            let content = self.blobs.get(&attachment.blob_sha256)?;
            if content.is_empty() && attachment.size > 0 {
                return Err(CoreError::Invalid(format!(
                    "файл вложения недоступен: {}",
                    attachment.file_name
                )));
            }
            out.push(OutboundAttachment {
                file_name: attachment.file_name,
                mime_type: attachment.mime_type,
                content,
            });
        }
        Ok(out)
    }

    async fn local_message(
        &self,
        message_id: i64,
    ) -> CoreResult<(
        AccountRecord,
        crate::adapters::sqlite::MessageRecord,
        String,
    )> {
        let message = self
            .messages
            .get(message_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("письмо не найдено".into()))?;
        let account = self.writable_account(&message.account_id).await?;
        let remote_id = message
            .remote_id
            .clone()
            .ok_or_else(|| CoreError::Invalid("у письма нет Gmail message id".into()))?;
        Ok((account, message, remote_id))
    }

    /// Одна повторная попытка только для идемпотентных операций: `modify`,
    /// `trash`, `untrash` и чтение метаданных. `messages.send` не повторяется.
    async fn call_idempotent<F, Fut, T>(&self, account_id: &str, mut call: F) -> CoreResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, GmailWriteError>>,
    {
        let mut attempt = 0;
        loop {
            match call().await {
                Ok(value) => return Ok(value),
                Err(err) => {
                    let retryable = matches!(
                        err,
                        GmailWriteError::Indeterminate
                            | GmailWriteError::Api(GmailApiError::Unavailable)
                            | GmailWriteError::Api(GmailApiError::RateLimit)
                    );
                    if retryable && attempt == 0 {
                        attempt += 1;
                        tracing::warn!(
                            account_id,
                            "повтор идемпотентной операции Gmail после временной ошибки"
                        );
                        continue;
                    }
                    return Err(self.map_write_error(account_id, err).await);
                }
            }
        }
    }

    async fn apply_server_labels(
        &self,
        message: &crate::adapters::sqlite::MessageRecord,
        meta: &GmailMessageMeta,
    ) -> CoreResult<()> {
        let mailboxes = self.mailboxes.list_by_account(&message.account_id).await?;
        let mailbox_ids: Vec<i64> = mailboxes
            .iter()
            .filter(|mailbox| {
                meta.label_ids
                    .iter()
                    .any(|label| label == &mailbox.remote_key)
            })
            .map(|mailbox| mailbox.id)
            .collect();
        self.messages.set_labels(message.id, &mailbox_ids).await?;
        let mut flags = Flags::from_bits_truncate(message.flags as u32);
        let unread = meta.label_ids.iter().any(|label| label == "UNREAD");
        flags.set(Flags::SEEN, !unread);
        self.messages
            .update_flags(message.id, i64::from(flags.bits()))
            .await?;
        Ok(())
    }

    async fn modify_remote_labels(
        &self,
        message_id: i64,
        add: &[&str],
        remove: &[&str],
    ) -> CoreResult<()> {
        let (_account, message, remote_id) = self.local_message(message_id).await?;
        let add: Vec<String> = add.iter().map(|value| (*value).to_string()).collect();
        let remove: Vec<String> = remove.iter().map(|value| (*value).to_string()).collect();
        let token = self.tokens.access_token(&message.account_id).await?;
        let backend = self.backend.clone();
        let account_id = message.account_id.clone();
        let meta = self
            .call_idempotent(&account_id, move || {
                let backend = backend.clone();
                let token = token.clone();
                let remote_id = remote_id.clone();
                let add = add.clone();
                let remove = remove.clone();
                async move {
                    backend
                        .modify_message(&token, &remote_id, &add, &remove)
                        .await
                }
            })
            .await?;
        self.apply_server_labels(&message, &meta).await
    }

    /// Отмечает письмо прочитанным или непрочитанным (`UNREAD`).
    /// Возвращает итоговый флаг «непрочитано».
    pub async fn mark_read(&self, message_id: i64, read: bool) -> CoreResult<bool> {
        let (_account, message, _remote_id) = self.local_message(message_id).await?;
        let is_unread = (message.flags as u32 & Flags::SEEN.bits()) == 0;
        if read != is_unread {
            return Ok(is_unread);
        }
        if read {
            self.modify_remote_labels(message_id, &[], &["UNREAD"])
                .await?;
        } else {
            self.modify_remote_labels(message_id, &["UNREAD"], &[])
                .await?;
        }
        Ok(!read)
    }

    /// Архивирует письмо: снимает метку `INBOX`.
    pub async fn archive(&self, message_id: i64) -> CoreResult<()> {
        self.modify_remote_labels(message_id, &[], &["INBOX"]).await
    }

    /// Переносит письмо в Spam: добавляет `SPAM`, снимает `INBOX`.
    pub async fn spam(&self, message_id: i64) -> CoreResult<()> {
        self.modify_remote_labels(message_id, &["SPAM"], &["INBOX"])
            .await
    }

    /// Переносит письмо в корзину через `messages.trash`.
    pub async fn trash(&self, message_id: i64) -> CoreResult<()> {
        let (_account, message, remote_id) = self.local_message(message_id).await?;
        let token = self.tokens.access_token(&message.account_id).await?;
        let backend = self.backend.clone();
        let account_id = message.account_id.clone();
        let meta = self
            .call_idempotent(&account_id, move || {
                let backend = backend.clone();
                let token = token.clone();
                let remote_id = remote_id.clone();
                async move { backend.trash_message(&token, &remote_id).await }
            })
            .await?;
        self.apply_server_labels(&message, &meta).await
    }

    /// Восстанавливает письмо из Spam или Trash во «Входящие» без дубликата:
    /// `untrash` (если в корзине) и `modify` с добавлением `INBOX`.
    /// Возвращает id папки «Входящие».
    pub async fn restore(&self, message_id: i64) -> CoreResult<i64> {
        let (account, message, remote_id) = self.local_message(message_id).await?;
        let token = self.tokens.access_token(&message.account_id).await?;
        let backend = self.backend.clone();
        let account_id = message.account_id.clone();
        let mut meta = self
            .call_idempotent(&account_id, move || {
                let backend = backend.clone();
                let token = token.clone();
                let remote_id = remote_id.clone();
                async move { backend.get_message_meta(&token, &remote_id).await }
            })
            .await?;
        if meta.label_ids.iter().any(|label| label == "TRASH") {
            let token = self.tokens.access_token(&message.account_id).await?;
            let backend = self.backend.clone();
            let account_id = message.account_id.clone();
            let remote_id = remote_id_for(&message)?;
            meta = self
                .call_idempotent(&account_id, move || {
                    let backend = backend.clone();
                    let token = token.clone();
                    let remote_id = remote_id.clone();
                    async move { backend.untrash_message(&token, &remote_id).await }
                })
                .await?;
        }
        // `TRASH` снимается только через `messages.untrash`; `modify` не должен
        // пытаться удалить метку корзины. `SPAM` снимаем, только если она есть.
        let spammed = meta.label_ids.iter().any(|label| label == "SPAM");
        let needs_inbox = !meta.label_ids.iter().any(|label| label == "INBOX") || spammed;
        if needs_inbox {
            let token = self.tokens.access_token(&message.account_id).await?;
            let backend = self.backend.clone();
            let account_id = message.account_id.clone();
            let remote_id = remote_id_for(&message)?;
            let add = vec!["INBOX".to_string()];
            let remove = if spammed {
                vec!["SPAM".to_string()]
            } else {
                Vec::new()
            };
            meta = self
                .call_idempotent(&account_id, move || {
                    let backend = backend.clone();
                    let token = token.clone();
                    let remote_id = remote_id.clone();
                    let add = add.clone();
                    let remove = remove.clone();
                    async move {
                        backend
                            .modify_message(&token, &remote_id, &add, &remove)
                            .await
                    }
                })
                .await?;
        }
        self.apply_server_labels(&message, &meta).await?;
        let inbox = self
            .mailboxes
            .find_by_role(&account.id, "inbox")
            .await?
            .ok_or_else(|| CoreError::NotFound("папка «Входящие» не найдена".into()))?;
        Ok(inbox.id)
    }

    pub async fn bulk_mark_read(&self, message_ids: &[i64], read: bool) -> CoreResult<BulkResult> {
        let mut processed = 0;
        let mut failed = 0;
        let mut errors = Vec::new();
        for &message_id in message_ids {
            match self.mark_read(message_id, read).await {
                Ok(_) => processed += 1,
                Err(err @ CoreError::OAuth(_)) => return Err(err),
                Err(err) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(err.to_string());
                    }
                }
            }
        }
        Ok(BulkResult {
            requested: message_ids.len(),
            processed,
            failed,
            errors,
        })
    }

    pub async fn bulk_archive(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.bulk_simple(message_ids, BulkOp::Archive).await
    }

    pub async fn bulk_spam(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.bulk_simple(message_ids, BulkOp::Spam).await
    }

    pub async fn bulk_trash(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.bulk_simple(message_ids, BulkOp::Trash).await
    }

    async fn bulk_simple(&self, message_ids: &[i64], op: BulkOp) -> CoreResult<BulkResult> {
        let mut processed = 0;
        let mut failed = 0;
        let mut errors = Vec::new();
        for &message_id in message_ids {
            let result = match op {
                BulkOp::Archive => self.archive(message_id).await,
                BulkOp::Spam => self.spam(message_id).await,
                BulkOp::Trash => self.trash(message_id).await,
            };
            match result {
                Ok(()) => processed += 1,
                Err(err @ CoreError::OAuth(_)) => return Err(err),
                Err(err) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(err.to_string());
                    }
                }
            }
        }
        Ok(BulkResult {
            requested: message_ids.len(),
            processed,
            failed,
            errors,
        })
    }

    pub async fn bulk_restore(&self, message_ids: &[i64]) -> CoreResult<RestoreResult> {
        let mut processed = 0;
        let mut failed = 0;
        let mut errors = Vec::new();
        let mut restored = Vec::new();
        for &message_id in message_ids {
            match self.restore(message_id).await {
                Ok(mailbox_id) => {
                    processed += 1;
                    restored.push(RestoredMessage {
                        message_id,
                        mailbox_id,
                        fell_back_to_inbox: false,
                    });
                }
                Err(err @ CoreError::OAuth(_)) => return Err(err),
                Err(err) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(err.to_string());
                    }
                }
            }
        }
        Ok(RestoreResult {
            requested: message_ids.len(),
            processed,
            failed,
            errors,
            fell_back_to_inbox: false,
            restored,
        })
    }
}

enum BulkOp {
    Archive,
    Spam,
    Trash,
}

fn remote_id_for(message: &crate::adapters::sqlite::MessageRecord) -> CoreResult<String> {
    message
        .remote_id
        .clone()
        .ok_or_else(|| CoreError::Invalid("у письма нет Gmail message id".into()))
}

fn html_to_text(html: &str) -> String {
    html2text::from_read(html.as_bytes(), 80).unwrap_or_default()
}

fn to_recipients(list: &[Address]) -> Vec<MailRecipient> {
    list.iter()
        .filter(|a| !a.email.trim().is_empty())
        .map(|a| MailRecipient {
            name: a.name.clone().filter(|n| !n.trim().is_empty()),
            email: a.email.trim().to_string(),
        })
        .collect()
}

/// Проверяет размеры MIME и кодирует `raw` в base64url без padding.
fn encode_raw(raw: &[u8]) -> CoreResult<String> {
    if raw.len() > GMAIL_MAX_MESSAGE_BYTES {
        return Err(CoreError::Invalid(format!(
            "письмо слишком большое для Gmail (максимум {} МБ)",
            GMAIL_MAX_MESSAGE_BYTES / (1024 * 1024)
        )));
    }
    let encoded = base64url_encode(raw);
    if encoded.len() > GMAIL_MAX_RAW_ENCODED_BYTES {
        return Err(CoreError::Invalid(
            "письмо слишком большое для Gmail API".into(),
        ));
    }
    Ok(encoded)
}

pub fn base64url_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        }
    }
    out
}

/// Извлекает Message-ID из заголовков RFC 5322 (с учётом fold).
fn extract_message_id(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let header_end = text.find("\r\n\r\n").or_else(|| text.find("\n\n"))?;
    let head = &text[..header_end];
    let mut unfolded = String::new();
    for line in head.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            unfolded.push(' ');
            unfolded.push_str(line.trim());
        } else {
            unfolded.push('\n');
            unfolded.push_str(line);
        }
    }
    for line in unfolded.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("message-id") {
                return normalize_message_id(value.trim());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_rfc4648_without_padding() {
        assert_eq!(base64url_encode(b""), "");
        assert_eq!(base64url_encode(b"f"), "Zg");
        assert_eq!(base64url_encode(b"fo"), "Zm8");
        assert_eq!(base64url_encode(b"foo"), "Zm9v");
        assert_eq!(base64url_encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(
            crate::services::gmail::decode_base64url("-_8").unwrap(),
            vec![0xfb, 0xff]
        );
    }

    #[test]
    fn extracts_folded_message_id_header() {
        let raw = b"From: a@example.com\r\nSubject: test\r\nMessage-ID:\r\n <abc@example.com>\r\n\r\nbody";
        assert_eq!(
            extract_message_id(raw).as_deref(),
            Some("<abc@example.com>")
        );
        let no_header = b"From: a@example.com\r\n\r\nMessage-ID: <no@example.com>";
        assert_eq!(extract_message_id(no_header), None);
    }
}
