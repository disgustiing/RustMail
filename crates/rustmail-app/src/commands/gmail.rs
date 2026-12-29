//! IPC-команды Gmail: синхронизация через Gmail REST API и обновление меток.
//! Токены и OAuth-секреты через границу IPC не передаются.

use tauri::{AppHandle, Emitter, State};

use super::accounts::VerifiedMailbox;
use super::messages::acquire_sync_lock;
use super::{AccountSynced, CommandError};
use crate::setup::StorageState;

pub const ACCOUNT_SYNCED_EVENT: &str = "account-synced";

#[tauri::command]
pub async fn sync_gmail_account(
    account_id: String,
    app: AppHandle,
    state: State<'_, StorageState>,
) -> Result<rustmail_core::services::gmail::GmailSyncSummary, CommandError> {
    let guard = acquire_sync_lock(&state)?;
    let summary = state
        .sync_router
        .sync_gmail(&account_id)
        .await
        .map_err(CommandError::from)?;
    drop(guard);
    if let Err(err) = app.emit(
        ACCOUNT_SYNCED_EVENT,
        &AccountSynced {
            account_id: account_id.clone(),
        },
    ) {
        tracing::warn!(error = %err, "не удалось отправить событие account-synced");
    }
    Ok(summary)
}

#[tauri::command]
pub async fn refresh_gmail_labels(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<Vec<VerifiedMailbox>, CommandError> {
    let _guard = acquire_sync_lock(&state)?;
    let mailboxes = state
        .sync_router
        .refresh_labels(&account_id)
        .await
        .map_err(CommandError::from)?;
    Ok(mailboxes
        .into_iter()
        .map(|mailbox| VerifiedMailbox {
            remote_key: mailbox.remote_key,
            name: mailbox.name,
            role: rustmail_core::domain::mailbox::MailboxRole::parse(&mailbox.role)
                .unwrap_or(rustmail_core::domain::mailbox::MailboxRole::Custom),
            delimiter: mailbox.delimiter,
        })
        .collect())
}
