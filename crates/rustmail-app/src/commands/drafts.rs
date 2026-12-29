//! IPC-команды черновиков: локальное сохранение, список, удаление и
//! синхронизация с серверной папкой Drafts.

use serde::{Deserialize, Serialize};
use tauri::State;

use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRepo};
use rustmail_core::domain::draft::{BodyFormat, DraftContent};
use rustmail_core::domain::message::Address;
use rustmail_core::services::drafts::{DraftService, DraftSyncState};

use super::CommandError;
use crate::setup::StorageState;

pub(crate) fn draft_service_for(state: &StorageState) -> DraftService {
    DraftService::new(
        std::sync::Arc::new(state.pool.clone()),
        AccountRepo::new(state.pool.clone()),
        MailboxRepo::new(state.pool.clone()),
        state.secrets.clone(),
        state.appender.clone(),
        state.fetcher.clone(),
    )
}

fn draft_service(state: &StorageState) -> DraftService {
    draft_service_for(state)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftContentInput {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    pub body_html: Option<String>,
    pub body_format: BodyFormat,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
}

impl From<DraftContentInput> for DraftContent {
    fn from(input: DraftContentInput) -> Self {
        Self {
            to: input.to,
            cc: input.cc,
            bcc: input.bcc,
            subject: input.subject,
            body: input.body,
            body_html: input.body_html,
            body_format: input.body_format,
            in_reply_to: input.in_reply_to,
            references: input.references,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    pub id: String,
    pub account_id: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    pub body_html: Option<String>,
    pub body_format: BodyFormat,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub synced_to_server: bool,
    pub sync_error: Option<String>,
    pub send_state: rustmail_core::domain::draft::DraftSendState,
    pub content_revision: i64,
    pub recovery_required: bool,
    pub updated_at: i64,
}

impl From<rustmail_core::domain::draft::Draft> for DraftView {
    fn from(d: rustmail_core::domain::draft::Draft) -> Self {
        Self {
            id: d.id,
            account_id: d.account_id,
            to: d.to,
            cc: d.cc,
            bcc: d.bcc,
            subject: d.subject,
            body: d.body,
            body_html: d.body_html,
            body_format: d.body_format,
            in_reply_to: d.in_reply_to,
            references: d.references,
            synced_to_server: (d.remote_uid.is_some() || d.remote_key.is_some())
                && d.sync_error.is_none(),
            sync_error: d.sync_error,
            send_state: d.send_state,
            content_revision: d.content_revision,
            recovery_required: d.recovery_required,
            updated_at: d.updated_at,
        }
    }
}

#[tauri::command]
pub async fn list_drafts(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<Vec<DraftView>, CommandError> {
    let drafts = draft_service(&state).list(&account_id).await?;
    Ok(drafts.into_iter().map(DraftView::from).collect())
}

#[tauri::command]
pub async fn get_draft(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<DraftView, CommandError> {
    Ok(draft_service(&state).get(&draft_id).await?.into())
}

#[tauri::command]
pub async fn save_draft(
    account_id: String,
    draft_id: Option<String>,
    content: DraftContentInput,
    expected_revision: Option<i64>,
    state: State<'_, StorageState>,
) -> Result<DraftView, CommandError> {
    if draft_id.is_some() && expected_revision.is_none() {
        return Err(CommandError::new(
            "invalid",
            "версия черновика неизвестна; обновите его",
        ));
    }
    let saved = draft_service(&state)
        .save_with_revision(
            &account_id,
            draft_id.as_deref(),
            content.into(),
            expected_revision,
        )
        .await?;
    Ok(saved.into())
}

/// Gmail-черновик синхронизируется через Gmail REST, IMAP — через APPEND.
async fn draft_is_gmail(state: &StorageState, draft_id: &str) -> Result<bool, CommandError> {
    use rustmail_core::adapters::sqlite::DraftRepo as _;
    let draft = state.pool.get(draft_id).await?.ok_or_else(|| {
        CommandError::from(rustmail_core::error::CoreError::NotFound(
            "черновик не найден".into(),
        ))
    })?;
    let record = AccountRepo::new(state.pool.clone())
        .get(&draft.account_id)
        .await?
        .ok_or_else(|| {
            CommandError::from(rustmail_core::error::CoreError::NotFound(
                "аккаунт не найден".into(),
            ))
        })?;
    Ok(rustmail_core::services::sync_backend::backend_for(&record)?
        == rustmail_core::services::sync_backend::SyncBackend::GmailRest)
}

#[tauri::command]
pub async fn sync_draft(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<DraftSyncState, CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        return Ok(state.gmail.sync_draft(&draft_id).await?);
    }
    Ok(draft_service(&state).sync_to_server(&draft_id).await?)
}

#[tauri::command]
pub async fn recover_draft_sync(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<DraftSyncState, CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        return Err(CommandError::new(
            "invalid",
            "восстановление IMAP недоступно для Gmail",
        ));
    }
    Ok(draft_service(&state).recover_sync(&draft_id).await?)
}

#[tauri::command]
pub async fn resolve_draft_append(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        return Err(CommandError::new(
            "invalid",
            "это действие недоступно для Gmail",
        ));
    }
    draft_service(&state)
        .resolve_uncertain_append(&draft_id)
        .await?;
    Ok(())
}

#[tauri::command]
pub async fn resolve_draft_delete(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        return Err(CommandError::new(
            "invalid",
            "это действие недоступно для Gmail",
        ));
    }
    draft_service(&state)
        .resolve_uncertain_delete(&draft_id)
        .await?;
    Ok(())
}

#[tauri::command]
pub async fn delete_draft(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        state.gmail.delete_draft(&draft_id).await?;
        return Ok(());
    }
    draft_service(&state).delete(&draft_id).await?;
    Ok(())
}

#[tauri::command]
pub async fn resolve_draft_send(
    draft_id: String,
    confirmed_sent: bool,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    if draft_is_gmail(&state, &draft_id).await? {
        return Err(CommandError::new(
            "invalid",
            "для Gmail это действие недоступно",
        ));
    }
    let service = draft_service(&state);
    service
        .resolve_uncertain_send(&draft_id, confirmed_sent)
        .await?;
    if confirmed_sent {
        service.delete(&draft_id).await?;
    }
    Ok(())
}

/* ---------- Вложения черновиков (Этап 6.5) ---------- */

use std::sync::Arc;

use rustmail_core::adapters::sqlite::BlobRepo;
use rustmail_core::domain::draft::DraftAttachment;
use rustmail_core::services::draft_attachments::{DraftAttachmentService, IncomingAttachment};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentView {
    pub id: i64,
    pub draft_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size: i64,
}

impl From<DraftAttachment> for AttachmentView {
    fn from(a: DraftAttachment) -> Self {
        Self {
            id: a.id,
            draft_id: a.draft_id,
            file_name: a.file_name,
            mime_type: a.mime_type,
            size: a.size,
        }
    }
}

pub fn attachment_service(state: &StorageState) -> DraftAttachmentService {
    DraftAttachmentService::new(
        Arc::new(state.pool.clone()),
        BlobRepo::new(state.pool.clone()),
        Arc::new(state.blobs.clone()),
    )
}

/// Backend сам проверяет лимиты, нормализует имя и определяет MIME; frontend
/// передаёт только содержимое выбранного файла и исходное имя.
#[tauri::command]
pub async fn attach_draft_file(
    draft_id: String,
    file_name: String,
    claimed_mime: Option<String>,
    bytes: Vec<u8>,
    state: State<'_, StorageState>,
) -> Result<AttachmentView, CommandError> {
    let service = attachment_service(&state);
    let saved = service
        .add(
            &draft_id,
            IncomingAttachment {
                file_name,
                claimed_mime,
                reader: Box::new(std::io::Cursor::new(bytes)),
            },
        )
        .await?;
    Ok(saved.into())
}

#[tauri::command]
pub async fn remove_draft_attachment(
    draft_id: String,
    attachment_id: i64,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    attachment_service(&state)
        .remove(&draft_id, attachment_id)
        .await?;
    Ok(())
}

#[tauri::command]
pub async fn list_draft_attachments(
    draft_id: String,
    state: State<'_, StorageState>,
) -> Result<Vec<AttachmentView>, CommandError> {
    Ok(attachment_service(&state)
        .list(&draft_id)
        .await?
        .into_iter()
        .map(AttachmentView::from)
        .collect())
}
