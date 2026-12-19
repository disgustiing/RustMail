//! Сервис черновиков: локальное сохранение в SQLite и необязательная
//! синхронизация с серверной папкой Drafts через IMAP APPEND.
//!
//! Локальная запись — источник истины и всегда сохраняется первой. Ошибка
//! серверной синхронизации не удаляет и не откатывает локальный черновик.

use std::sync::Arc;

use serde::Serialize;
use uuid::Uuid;

use crate::adapters::smtp::build_mime;
use crate::adapters::sqlite::{AccountRepo, DraftRepo, MailboxRepo};
use crate::domain::account::ImapSecurity;
use crate::domain::draft::{now_ts, Draft, DraftContent};
use crate::domain::mailbox::{resolve_drafts_index, MailboxRole};
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{DeleteRequest, ImapAppend, ImapCredentials, ImapEndpoint, ImapFetch};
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
        self.drafts.list_by_account(account_id).await
    }

    pub async fn get(&self, id: &str) -> CoreResult<Draft> {
        self.drafts
            .get(id)
            .await?
            .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))
    }

    /// Создаёт новый черновик либо обновляет существующий.
    pub async fn save(
        &self,
        account_id: &str,
        draft_id: Option<&str>,
        content: DraftContent,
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
            created_at: now,
            updated_at: now,
        };
        self.drafts.upsert(&draft).await?;
        Ok(draft)
    }

    /// Удаляет черновик локально. Серверная копия удаляется best-effort:
    /// её недоступность не мешает удалить черновик в приложении.
    pub async fn delete(&self, id: &str) -> CoreResult<()> {
        let draft = self.get(id).await?;
        if let Some(remote_uid) = draft.remote_uid {
            if let Some(remote_key) = draft.remote_key.clone() {
                if let Err(err) = self.delete_remote(&draft, &remote_key, remote_uid).await {
                    tracing::warn!(
                        draft_id = %draft.id,
                        error = %err,
                        "не удалось удалить серверную копию черновика"
                    );
                }
            }
        }
        self.drafts.delete(id).await
    }

    /// Выгружает актуальное содержимое черновика в папку Drafts.
    /// Порядок: APPEND новой копии → только после успеха удаляется старая.
    pub async fn sync_to_server(&self, id: &str) -> CoreResult<DraftSyncState> {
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
        let raw = match build_draft_mime(&draft, &self.accounts, &draft.account_id).await {
            Ok(raw) => raw,
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
        };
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
            Ok(uid) => uid.map(i64::from),
            Err(err) => {
                let reason = err.to_string();
                self.drafts.set_sync_error(id, Some(&reason)).await?;
                return Ok(DraftSyncState::Failed { reason });
            }
        };
        // Новая копия уже на сервере: можно удалять старую.
        if let (Some(old_uid), Some(remote_key)) = (draft.remote_uid, draft.remote_key.clone()) {
            if Some(old_uid) != new_uid {
                if let Err(err) = self.delete_remote(&draft, &remote_key, old_uid).await {
                    tracing::warn!(
                        draft_id = %draft.id,
                        error = %err,
                        "не удалось удалить старую серверную копию черновика"
                    );
                }
            }
        }
        let remote_uid = new_uid.or(draft.remote_uid);
        let remote_uid_validity = if new_uid.is_some() {
            drafts_mailbox.uid_validity
        } else {
            draft.remote_uid_validity
        };
        self.drafts
            .mark_synced(
                id,
                remote_uid,
                remote_uid_validity,
                &drafts_mailbox.remote_key,
            )
            .await?;
        Ok(DraftSyncState::Synced)
    }

    async fn delete_remote(
        &self,
        draft: &Draft,
        remote_key: &str,
        remote_uid: i64,
    ) -> CoreResult<()> {
        let Ok(uid) = u32::try_from(remote_uid) else {
            return Ok(());
        };
        let (endpoint, credentials) = self.connection(&draft.account_id).await?;
        self.fetch
            .delete_messages(DeleteRequest {
                endpoint,
                credentials,
                mailbox_remote_key: remote_key.to_string(),
                uids: vec![uid],
            })
            .await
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
        let password = self
            .secrets
            .get(&record.secret_ref)?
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

fn to_recipients(list: &[crate::domain::message::Address]) -> Vec<MailRecipient> {
    list.iter()
        .filter(|a| !a.email.trim().is_empty())
        .map(|a| MailRecipient {
            name: a.name.clone().filter(|n| !n.trim().is_empty()),
            email: a.email.trim().to_string(),
        })
        .collect()
}
