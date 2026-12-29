//! Сервис черновиков: локальное сохранение в SQLite и необязательная
//! синхронизация с серверной папкой Drafts через IMAP APPEND.
//!
//! Локальная запись — источник истины и всегда сохраняется первой. Ошибка
//! серверной синхронизации не удаляет и не откатывает локальный черновик.

use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::adapters::smtp::build_mime;
use crate::adapters::sqlite::{AccountRepo, DraftRepo, MailboxRepo};
use crate::domain::account::ImapSecurity;
use crate::domain::draft::{now_ts, Draft, DraftContent, DraftSendState};
use crate::domain::mailbox::{resolve_drafts_index, MailboxRole};
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{DraftCopyRequest, ImapAppend, ImapCredentials, ImapEndpoint, ImapFetch};
use crate::ports::mail::{MailRecipient, OutboundMail};
use crate::ports::secrets::SecretStore;

/// Максимальный размер текста черновика (защита от случайной перегрузки БД).
pub const MAX_DRAFT_BODY_BYTES: usize = 10 * 1024 * 1024;

/// Итог попытки выгрузить черновик на сервер.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DraftSyncState {
    Synced,
    /// Нет папки Drafts или нет подключения — черновик сохранён только локально.
    LocalOnly {
        reason: String,
    },
    /// Сервер ответил ошибкой; локальный черновик сохранён.
    Failed {
        reason: String,
    },
}

#[derive(Clone)]
pub struct DraftService {
    drafts: Arc<dyn DraftRepo>,
    accounts: AccountRepo,
    mailboxes: MailboxRepo,
    secrets: Arc<dyn SecretStore>,
    append: Arc<dyn ImapAppend>,
    fetch: Arc<dyn ImapFetch>,
}

impl DraftService {
    pub fn new(
        drafts: Arc<dyn DraftRepo>,
        accounts: AccountRepo,
        mailboxes: MailboxRepo,
        secrets: Arc<dyn SecretStore>,
        append: Arc<dyn ImapAppend>,
        fetch: Arc<dyn ImapFetch>,
    ) -> Self {
        Self {
            drafts,
            accounts,
            mailboxes,
            secrets,
            append,
            fetch,
        }
    }

    pub async fn list(&self, account_id: &str) -> CoreResult<Vec<Draft>> {
        let records = self.drafts.list_by_account(account_id).await?;
        let is_imap = self.accounts.get(account_id).await?.is_some_and(|account| {
            crate::services::sync_backend::backend_for(&account)
                .is_ok_and(|backend| backend == crate::services::sync_backend::SyncBackend::Imap)
        });
        if is_imap {
            for draft in &records {
                if draft.send_state == DraftSendState::Syncing
                    && draft.recovery_required
                    && self.drafts.claim_recovery_check(&draft.id).await?
                {
                    if let Err(err) = self.recover_sync(&draft.id).await {
                        tracing::warn!(draft_id = %draft.id, error = %err, "проверка прерванного APPEND не завершилась");
                    }
                }
            }
            return self.drafts.list_by_account(account_id).await;
        }
        Ok(records)
    }

    pub async fn get(&self, id: &str) -> CoreResult<Draft> {
        self.drafts
            .get(id)
            .await?
            .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))
    }

    /// Claim a persisted draft before SMTP. A second click or another window
    /// cannot claim the same draft until its outcome has been resolved.
    pub async fn begin_send(&self, id: &str, account_id: &str) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if draft.account_id != account_id {
            return Err(CoreError::Invalid(
                "черновик принадлежит другому аккаунту".into(),
            ));
        }
        if !self
            .drafts
            .transition_send_state(id, DraftSendState::Active, DraftSendState::Sending)
            .await?
        {
            return Err(CoreError::Invalid(
                "черновик уже отправляется или требует проверки результата".into(),
            ));
        }
        Ok(())
    }

    pub async fn record_send_result(&self, id: &str, state: DraftSendState) -> CoreResult<()> {
        if !matches!(
            state,
            DraftSendState::Active
                | DraftSendState::Indeterminate
                | DraftSendState::SentPendingCleanup
        ) {
            return Err(CoreError::Invalid("некорректное состояние отправки".into()));
        }
        if !self
            .drafts
            .transition_send_state(id, DraftSendState::Sending, state)
            .await?
        {
            return Err(CoreError::Invalid(
                "состояние отправки черновика уже изменилось".into(),
            ));
        }
        Ok(())
    }

    /// Explicit user resolution after checking Sent and the recipient. No SMTP
    /// operation takes place here.
    pub async fn resolve_uncertain_send(&self, id: &str, confirmed_sent: bool) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if !matches!(
            draft.send_state,
            DraftSendState::Sending | DraftSendState::Indeterminate
        ) {
            return Err(CoreError::Invalid(
                "черновик не ожидает проверки отправки".into(),
            ));
        }
        let target = if confirmed_sent {
            DraftSendState::SentPendingCleanup
        } else {
            DraftSendState::Active
        };
        if !self
            .drafts
            .transition_send_state(id, draft.send_state, target)
            .await?
        {
            return Err(CoreError::Invalid("состояние черновика изменилось".into()));
        }
        Ok(())
    }

    /// Создаёт новый черновик либо обновляет существующий.
    pub async fn save(
        &self,
        account_id: &str,
        draft_id: Option<&str>,
        content: DraftContent,
    ) -> CoreResult<Draft> {
        self.save_with_revision(account_id, draft_id, content, None)
            .await
    }

    /// The UI passes the revision it loaded. A delayed autosave from another
    /// window must not overwrite content saved after a recovery transition.
    pub async fn save_with_revision(
        &self,
        account_id: &str,
        draft_id: Option<&str>,
        content: DraftContent,
        expected_revision: Option<i64>,
    ) -> CoreResult<Draft> {
        validate_content(&content)?;
        if self.accounts.get(account_id).await?.is_none() {
            return Err(CoreError::NotFound("аккаунт не найден".into()));
        }
        if let Some(id) = draft_id {
            let existing = self
                .drafts
                .get(id)
                .await?
                .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))?;
            if existing.account_id != account_id {
                return Err(CoreError::Invalid(
                    "черновик принадлежит другому аккаунту".into(),
                ));
            }
            if existing.send_state != DraftSendState::Active {
                return Err(CoreError::Invalid(
                    "отправленный черновик нельзя изменить или отправить повторно".into(),
                ));
            }
            if expected_revision.is_some_and(|revision| revision != existing.content_revision) {
                return Err(CoreError::Invalid(
                    "черновик изменился в другом окне; обновите его перед сохранением".into(),
                ));
            }
            let mut updated = existing;
            updated.to = content.to;
            updated.cc = content.cc;
            updated.bcc = content.bcc;
            updated.subject = content.subject;
            updated.body = content.body;
            updated.body_html = content.body_html;
            updated.body_format = content.body_format;
            updated.in_reply_to = content.in_reply_to;
            updated.references = content.references;
            updated.updated_at = now_ts();
            // Содержимое изменилось — прежняя серверная копия устарела.
            self.drafts.upsert(&updated).await?;
            updated.content_revision += 1;
            return Ok(updated);
        }
        let uuid = Uuid::now_v7().to_string();
        let message_id = format!("<draft.{uuid}@rustmail.local>");
        let now = now_ts();
        let draft = Draft {
            id: uuid,
            account_id: account_id.to_string(),
            message_id,
            to: content.to,
            cc: content.cc,
            bcc: content.bcc,
            subject: content.subject,
            body: content.body,
            body_html: content.body_html,
            body_format: content.body_format,
            in_reply_to: content.in_reply_to,
            references: content.references,
            remote_uid: None,
            remote_uid_validity: None,
            remote_key: None,
            last_sync_at: None,
            sync_error: None,
            send_state: DraftSendState::Active,
            content_revision: 0,
            copy_operation_id: None,
            copy_fingerprint: None,
            pending_operation_id: None,
            pending_fingerprint: None,
            append_phase: "none".into(),
            recovery_required: false,
            recovery_checked: false,
            delete_confirmed: false,
            delete_attempting: false,
            created_at: now,
            updated_at: now,
        };
        self.drafts.upsert(&draft).await?;
        Ok(draft)
    }

    /// A draft is removed locally only after its server copy is verified and
    /// removed. An absent or ambiguous search keeps the cleanup pending.
    pub async fn delete(&self, id: &str) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if draft.send_state == DraftSendState::Deleting {
            if !self.drafts.claim_delete_retry(id).await? {
                return Err(CoreError::Invalid(
                    "очистка черновика уже выполняется".into(),
                ));
            }
            let result = if draft.delete_confirmed {
                self.drafts.delete(id).await
            } else {
                self.delete_claimed(&draft).await
            };
            if let Err(err) = &result {
                self.drafts.release_delete_retry(id).await?;
                self.drafts
                    .set_sync_error(id, Some(&err.to_string()))
                    .await?;
            }
            return result;
        }
        if !matches!(
            draft.send_state,
            DraftSendState::Active | DraftSendState::SentPendingCleanup
        ) {
            return Err(CoreError::Invalid(
                "результат отправки нужно проверить до удаления черновика".into(),
            ));
        }
        if !self
            .drafts
            .transition_send_state(id, draft.send_state, DraftSendState::Deleting)
            .await?
        {
            return Err(CoreError::Invalid("черновик уже изменяется".into()));
        }
        let result = self.delete_claimed(&draft).await;
        if let Err(err) = &result {
            self.drafts.release_delete_retry(id).await?;
            self.drafts
                .set_sync_error(id, Some(&err.to_string()))
                .await?;
            // The server may have completed EXPUNGE before a connection error.
            // Keep deletion claimed until a verified outcome or manual review.
        }
        result
    }

    async fn delete_claimed(&self, draft: &Draft) -> CoreResult<()> {
        let id = &draft.id;
        if draft.remote_uid.is_some() && draft.remote_key.is_none() {
            return Err(CoreError::Invalid(
                "неизвестна папка серверной копии черновика".into(),
            ));
        }
        if let Some(remote_key) = draft.remote_key.as_deref() {
            if draft.copy_operation_id.is_none() || draft.copy_fingerprint.is_none() {
                return Err(CoreError::Invalid(
                    "у старой серверной копии нет проверяемого маркера; требуется ручная очистка"
                        .into(),
                ));
            }
            let mailbox = self
                .drafts_mailbox(&draft.account_id)
                .await?
                .ok_or_else(|| {
                    CoreError::Invalid("папка серверных черновиков не найдена".into())
                })?;
            if mailbox.remote_key != remote_key {
                return Err(CoreError::Invalid(
                    "папка серверных черновиков изменилась; очистка ожидает проверки".into(),
                ));
            }
            let request = self.copy_request(draft, remote_key, true, None).await?;
            match self.fetch.delete_draft_copy(request).await {
                Ok(true) => {
                    self.drafts.mark_delete_confirmed(id).await?;
                }
                Ok(false) => {
                    let reason = "серверная копия не найдена; очистка ожидает ручной проверки";
                    self.drafts.set_sync_error(id, Some(reason)).await?;
                    return Err(CoreError::Invalid(reason.into()));
                }
                Err(err) => {
                    let reason = err.to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    return Err(err);
                }
            }
        }
        if draft.remote_key.is_none() {
            self.drafts.mark_delete_confirmed(id).await?;
        }
        self.drafts.delete(id).await
    }

    /// Explicit resolution of a deletion whose tagged result was lost.
    /// A fresh read-only search must prove no matching server copy remains.
    pub async fn resolve_uncertain_delete(&self, id: &str) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if draft.send_state != DraftSendState::Deleting || draft.delete_confirmed {
            return Err(CoreError::Invalid(
                "черновик не ожидает проверки удаления".into(),
            ));
        }
        if !self.drafts.claim_delete_retry(id).await? {
            return Err(CoreError::Invalid(
                "очистка черновика уже выполняется".into(),
            ));
        }
        let result = async {
            if let Some(remote_key) = draft.remote_key.as_deref() {
                let mailbox = self.drafts_mailbox(&draft.account_id).await?;
                if mailbox
                    .as_ref()
                    .is_none_or(|item| item.remote_key != remote_key)
                {
                    return Err(CoreError::Invalid(
                        "папка Drafts изменилась; ручная очистка остановлена".into(),
                    ));
                }
                let request = self.copy_request(&draft, remote_key, true, None).await?;
                if self.fetch.locate_draft_copy(request).await?.is_some() {
                    return Err(CoreError::Invalid(
                        "серверная копия ещё существует; локальная очистка остановлена".into(),
                    ));
                }
            }
            self.drafts.mark_delete_confirmed(id).await?;
            self.drafts.delete(id).await
        }
        .await;
        if result.is_err() {
            self.drafts.release_delete_retry(id).await?;
        }
        result
    }

    /// Выгружает актуальное содержимое черновика в папку Drafts.
    /// The local draft survives every remote failure. A previously appended
    /// copy is verified and removed before a replacement is attempted.
    pub async fn sync_to_server(&self, id: &str) -> CoreResult<DraftSyncState> {
        let current = self.get(id).await?;
        if current.send_state == DraftSendState::Syncing && current.recovery_required {
            return self.recover_sync(id).await;
        }
        if !self
            .drafts
            .transition_send_state(id, DraftSendState::Active, DraftSendState::Syncing)
            .await?
        {
            return Err(CoreError::Invalid(
                "черновик уже синхронизируется или отправляется".into(),
            ));
        }
        let result = self.sync_to_server_claimed(id).await;
        let current = self.get(id).await?;
        if current.send_state == DraftSendState::Syncing {
            if current.append_phase != "none" || current.recovery_required {
                self.drafts.require_recovery(id).await?;
            } else {
                self.drafts
                    .transition_send_state(id, DraftSendState::Syncing, DraftSendState::Active)
                    .await?;
            }
        }
        result
    }

    /// A read-only server lookup is the only automatic action after an
    /// interrupted APPEND. Zero or ambiguous results never trigger APPEND.
    pub async fn recover_sync(&self, id: &str) -> CoreResult<DraftSyncState> {
        let draft = self.get(id).await?;
        if draft.send_state == DraftSendState::Active
            && draft.copy_operation_id.is_some()
            && draft.pending_operation_id.is_none()
        {
            return Ok(DraftSyncState::Synced);
        }
        if draft.send_state != DraftSendState::Syncing || !draft.recovery_required {
            return Err(CoreError::Invalid(
                "черновик не ожидает восстановления".into(),
            ));
        }
        if draft.append_phase == "none"
            && draft.remote_key.is_none()
            && draft.pending_operation_id.is_none()
        {
            if self.drafts.release_unstarted_sync(id).await? {
                return Ok(DraftSyncState::LocalOnly {
                    reason: "APPEND не начинался; черновик снова доступен".into(),
                });
            }
            return Err(CoreError::Invalid(
                "состояние восстановления уже изменилось".into(),
            ));
        }
        let Some(remote_key) = draft.remote_key.as_deref() else {
            return Ok(DraftSyncState::Failed {
                reason: "папка серверного черновика неизвестна; требуется ручная проверка".into(),
            });
        };
        let mailbox = self.drafts_mailbox(&draft.account_id).await?;
        if mailbox
            .as_ref()
            .is_none_or(|item| item.remote_key != remote_key)
        {
            return Ok(DraftSyncState::Failed {
                reason: "папка Drafts изменилась; восстановление ожидает ручной проверки".into(),
            });
        }
        if draft.append_phase != "append_started" {
            return Ok(DraftSyncState::Failed {
                reason: "APPEND не был начат; состояние прежней серверной копии требует проверки"
                    .into(),
            });
        }
        let Some((operation_id, fingerprint)) = draft
            .pending_operation_id
            .as_deref()
            .zip(draft.pending_fingerprint.as_deref())
        else {
            return Ok(DraftSyncState::Failed { reason: "у прерванной операции нет подтверждаемого идентификатора; требуется ручная проверка".into() });
        };
        let request = self
            .copy_request(&draft, remote_key, true, Some((operation_id, fingerprint)))
            .await?;
        match self.fetch.locate_draft_copy(request).await {
            Ok(Some(location)) => {
                if !self
                    .drafts
                    .complete_append(
                        id,
                        (operation_id, fingerprint),
                        i64::from(location.uid),
                        i64::from(location.uid_validity),
                        remote_key,
                        true,
                    )
                    .await?
                {
                    return Err(CoreError::Invalid(
                        "состояние восстановления уже изменилось".into(),
                    ));
                }
                Ok(DraftSyncState::Synced)
            }
            Ok(None) => {
                let reason =
                    "копия не найдена; APPEND мог завершиться позднее, требуется ручная проверка"
                        .to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                Ok(DraftSyncState::Failed { reason })
            }
            Err(err) => {
                let reason = format!("не удалось однозначно проверить серверную копию: {err}");
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                Ok(DraftSyncState::Failed { reason })
            }
        }
    }

    /// Only an explicit user decision may release a zero-match APPEND. The
    /// read-only lookup is repeated at decision time; a match or error blocks.
    pub async fn resolve_uncertain_append(&self, id: &str) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if draft.send_state != DraftSendState::Syncing || !draft.recovery_required {
            return Err(CoreError::Invalid(
                "черновик не ожидает ручного разрешения APPEND".into(),
            ));
        }
        let remote_key = draft
            .remote_key
            .as_deref()
            .ok_or_else(|| CoreError::Invalid("папка серверного черновика неизвестна".into()))?;
        let mailbox = self.drafts_mailbox(&draft.account_id).await?;
        if mailbox
            .as_ref()
            .is_none_or(|item| item.remote_key != remote_key)
        {
            return Err(CoreError::Invalid(
                "папка Drafts изменилась; ручное разрешение остановлено".into(),
            ));
        }
        let marker = draft
            .pending_operation_id
            .as_deref()
            .zip(draft.pending_fingerprint.as_deref());
        if draft.pending_operation_id.is_some() != draft.pending_fingerprint.is_some() {
            return Err(CoreError::Invalid(
                "идентификатор прерванного APPEND неполон".into(),
            ));
        }
        let request = self.copy_request(&draft, remote_key, true, marker).await?;
        if self.fetch.locate_draft_copy(request).await?.is_some() {
            return Err(CoreError::Invalid(
                "серверная копия существует; ручное разрешение остановлено".into(),
            ));
        }
        if !self
            .drafts
            .resolve_recovery_manually(id, draft.pending_operation_id.as_deref())
            .await?
        {
            return Err(CoreError::Invalid(
                "состояние прерванного APPEND изменилось".into(),
            ));
        }
        Ok(())
    }

    async fn sync_to_server_claimed(&self, id: &str) -> CoreResult<DraftSyncState> {
        let draft = self.get(id).await?;
        let Some(drafts_mailbox) = self.drafts_mailbox(&draft.account_id).await? else {
            let reason = "папка «Черновики» не найдена".to_string();
            self.drafts.set_sync_error(id, Some(&reason)).await?;
            return Ok(DraftSyncState::LocalOnly { reason });
        };
        let (endpoint, credentials) = match self.connection(&draft.account_id).await {
            Ok(pair) => pair,
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::LocalOnly { reason });
            }
        };
        if draft.remote_key.as_deref() == Some(&drafts_mailbox.remote_key)
            && draft.remote_uid.is_none()
        {
            let request = self
                .copy_request(
                    &draft,
                    &drafts_mailbox.remote_key,
                    true,
                    draft
                        .pending_operation_id
                        .as_deref()
                        .zip(draft.pending_fingerprint.as_deref()),
                )
                .await?;
            return match self.fetch.locate_draft_copy(request).await {
                Ok(Some(_)) => {
                    self.drafts.require_recovery(id).await?;
                    let reason = "серверная копия найдена, но её содержимое после прерывания APPEND не подтверждено".to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    Ok(DraftSyncState::Failed { reason })
                }
                Ok(None) => {
                    self.drafts.require_recovery(id).await?;
                    let reason =
                        "серверная копия не найдена; повторное сохранение требует ручной проверки"
                            .to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    Ok(DraftSyncState::Failed { reason })
                }
                Err(err) => {
                    let reason = err.to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    Ok(DraftSyncState::Failed { reason })
                }
            };
        }
        let raw = match build_draft_mime(&draft, &self.accounts, &draft.account_id).await {
            Ok(raw) => raw,
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
        };
        if let Some(remote_key) = draft.remote_key.as_deref() {
            if remote_key != drafts_mailbox.remote_key {
                let reason =
                    "папка серверного черновика изменилась; требуется ручная проверка".to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
            if draft.copy_operation_id.is_none() || draft.copy_fingerprint.is_none() {
                let reason = "у прежней серверной копии нет проверяемого маркера; повторный APPEND остановлен".to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
            let request = self.copy_request(&draft, remote_key, true, None).await?;
            match self.fetch.delete_draft_copy(request).await {
                Ok(true) => {}
                Ok(false) => {
                    let reason = "прежняя серверная копия не найдена; повторный APPEND остановлен"
                        .to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    return Ok(DraftSyncState::Failed { reason });
                }
                Err(err) => {
                    let reason = err.to_string();
                    self.drafts.set_sync_error(id, Some(&reason)).await?;
                    return Ok(DraftSyncState::Failed { reason });
                }
            }
        }
        let operation_id = Uuid::now_v7().to_string();
        let fingerprint: String = Sha256::digest(&raw)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let raw = draft_mime_with_operation(raw, &operation_id, &fingerprint)?;
        self.drafts
            .prepare_append(id, &operation_id, &fingerprint)
            .await?;
        self.drafts
            .mark_append_started(id, &drafts_mailbox.remote_key)
            .await?;
        let appended = self
            .append
            .append(
                &endpoint,
                &credentials,
                &drafts_mailbox.remote_key,
                "\\Draft \\Seen",
                &raw,
            )
            .await;
        let new_uid = match appended {
            Ok(Some(uid)) => Some(i64::from(uid)),
            Ok(None) => {
                let request = self
                    .copy_request(
                        &draft,
                        &drafts_mailbox.remote_key,
                        true,
                        Some((&operation_id, &fingerprint)),
                    )
                    .await?;
                let reason = match self.fetch.locate_draft_copy(request).await {
                    Ok(Some(location)) => {
                        if !self
                            .drafts
                            .complete_append(
                                id,
                                (&operation_id, &fingerprint),
                                i64::from(location.uid),
                                i64::from(location.uid_validity),
                                &drafts_mailbox.remote_key,
                                false,
                            )
                            .await?
                        {
                            return Err(CoreError::Invalid("операция APPEND уже разрешена".into()));
                        }
                        return Ok(DraftSyncState::Synced);
                    }
                    Ok(None) => "APPEND не вернул UID; серверная копия не найдена".to_string(),
                    Err(err) => err.to_string(),
                };
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
        };
        let request = self
            .copy_request(
                &draft,
                &drafts_mailbox.remote_key,
                true,
                Some((&operation_id, &fingerprint)),
            )
            .await?;
        let location = match self.fetch.locate_draft_copy(request).await {
            Ok(Some(location)) if new_uid == Some(i64::from(location.uid)) => location,
            Ok(_) => {
                let reason = "APPENDUID не совпал с подтверждённой серверной копией".to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
        };
        if !self
            .drafts
            .complete_append(
                id,
                (&operation_id, &fingerprint),
                new_uid.expect("APPENDUID was present"),
                i64::from(location.uid_validity),
                &drafts_mailbox.remote_key,
                false,
            )
            .await?
        {
            return Err(CoreError::Invalid("операция APPEND уже разрешена".into()));
        }
        Ok(DraftSyncState::Synced)
    }

    async fn copy_request(
        &self,
        draft: &Draft,
        remote_key: &str,
        allow_search_fallback: bool,
        marker: Option<(&str, &str)>,
    ) -> CoreResult<DraftCopyRequest> {
        let (endpoint, credentials) = self.connection(&draft.account_id).await?;
        Ok(DraftCopyRequest {
            endpoint,
            credentials,
            mailbox_remote_key: remote_key.to_string(),
            message_id: draft.message_id.clone(),
            operation_id: marker
                .map(|(id, _)| id.to_string())
                .or_else(|| draft.copy_operation_id.clone()),
            content_fingerprint: marker
                .map(|(_, hash)| hash.to_string())
                .or_else(|| draft.copy_fingerprint.clone()),
            known_uid: draft.remote_uid.and_then(|uid| u32::try_from(uid).ok()),
            known_uid_validity: draft
                .remote_uid_validity
                .and_then(|validity| u32::try_from(validity).ok()),
            allow_search_fallback,
        })
    }

    async fn drafts_mailbox(
        &self,
        account_id: &str,
    ) -> CoreResult<Option<crate::adapters::sqlite::MailboxRecord>> {
        let records = self.mailboxes.list_by_account(account_id).await?;
        let items: Vec<(MailboxRole, &str, Option<&str>)> = records
            .iter()
            .map(|m| {
                (
                    MailboxRole::parse(&m.role).unwrap_or(MailboxRole::Custom),
                    m.name.as_str(),
                    m.delimiter.as_deref(),
                )
            })
            .collect();
        let Some(index) = resolve_drafts_index(&items) else {
            return Ok(None);
        };
        Ok(Some(records[index].clone()))
    }

    async fn connection(&self, account_id: &str) -> CoreResult<(ImapEndpoint, ImapCredentials)> {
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
                "синхронизация черновиков Gmail требует разрешения на запись",
            ));
        }
        let security = match record.imap_security.as_deref() {
            Some("tls") => ImapSecurity::Tls,
            Some("starttls") => ImapSecurity::StartTls,
            _ => return Err(CoreError::Invalid("у аккаунта не задан IMAP-сервер".into())),
        };
        let host = record
            .imap_host
            .clone()
            .filter(|h| !h.trim().is_empty())
            .ok_or_else(|| CoreError::Invalid("у аккаунта не задан IMAP-сервер".into()))?;
        let port = record
            .imap_port
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| CoreError::Invalid("некорректный порт IMAP".into()))?;
        let secret_ref = record.password_secret_ref()?;
        let password = self
            .secrets
            .get(secret_ref)?
            .filter(|p| !p.is_empty())
            .ok_or_else(|| CoreError::Invalid("пароль IMAP не найден".into()))?;
        Ok((
            ImapEndpoint {
                host,
                port,
                security,
            },
            ImapCredentials {
                username: record.username.clone(),
                password,
            },
        ))
    }
}

fn validate_content(content: &DraftContent) -> CoreResult<()> {
    if content.body.len() > MAX_DRAFT_BODY_BYTES
        || content
            .body_html
            .as_ref()
            .is_some_and(|html| html.len() > MAX_DRAFT_BODY_BYTES)
    {
        return Err(CoreError::Invalid("черновик слишком большой".into()));
    }
    if content.subject.len() > 5000 {
        return Err(CoreError::Invalid("слишком длинная тема черновика".into()));
    }
    if let Some(value) = &content.in_reply_to {
        if crate::domain::draft::normalize_message_id(value).is_none() {
            return Err(CoreError::Invalid(
                "некорректный заголовок In-Reply-To".into(),
            ));
        }
    }
    if content.references.len() > 100
        || content
            .references
            .iter()
            .any(|value| crate::domain::draft::normalize_message_id(value).is_none())
    {
        return Err(CoreError::Invalid(
            "некорректный заголовок References".into(),
        ));
    }
    Ok(())
}

/// Собирает MIME-представление черновика со стабильным Message-ID,
/// чтобы серверная копия сопоставлялась с локальной между синхронизациями.
async fn build_draft_mime(
    draft: &Draft,
    accounts: &AccountRepo,
    account_id: &str,
) -> CoreResult<Vec<u8>> {
    let account = accounts
        .get(account_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
    let to = to_recipients(&draft.to);
    let cc = to_recipients(&draft.cc);
    let bcc = to_recipients(&draft.bcc);
    let (text, html) = match draft.body_format {
        crate::domain::draft::BodyFormat::Html => (
            Some(draft.body.clone()),
            draft.body_html.clone().or_else(|| Some(draft.body.clone())),
        ),
        crate::domain::draft::BodyFormat::Text => (Some(draft.body.clone()), None),
    };
    let mail = OutboundMail {
        from_name: account.display_name.clone(),
        from_email: account.email.clone(),
        to,
        cc,
        bcc,
        subject: draft.subject.clone(),
        text,
        html,
        // Серверная копия Drafts синхронизируется без вложений: blob-файлы
        // остаются локальными (см. architecture.md §14.10).
        attachments: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        message_id: draft.message_id.clone(),
    };
    let (raw, _envelope) = build_mime(&mail)?;
    Ok(raw)
}

fn draft_mime_with_operation(
    mut raw: Vec<u8>,
    operation_id: &str,
    fingerprint: &str,
) -> CoreResult<Vec<u8>> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| {
            CoreError::Integrity("у MIME черновика нет разделителя заголовков".into())
        })?;
    let headers = format!("\r\nX-RustMail-Draft-Operation: {operation_id}\r\nX-RustMail-Draft-Content-SHA256: {fingerprint}");
    raw.splice(split..split, headers.bytes());
    Ok(raw)
}

fn to_recipients(list: &[crate::domain::message::Address]) -> Vec<MailRecipient> {
    list.iter()
        .filter(|a| !a.email.trim().is_empty())
        .map(|a| MailRecipient {
            name: a.name.clone().filter(|n| !n.trim().is_empty()),
            email: a.email.trim().to_string(),
        })
        .collect()
}
