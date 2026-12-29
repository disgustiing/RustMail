//! IPC-команды управления IMAP-аккаунтами. Пароль принимается только на входе
//! и никогда не возвращается во frontend.

use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRepo};
use rustmail_core::domain::mailbox::MailboxRole;
use rustmail_core::ports::RemoteMailbox;
use rustmail_core::services::accounts::{AccountAddInput, AccountService, AccountView};
use serde::Serialize;
use tauri::State;

use super::CommandError;
use crate::setup::StorageState;

fn service(state: &StorageState) -> AccountService {
    AccountService::new(
        state.probe.clone(),
        state.secrets.clone(),
        AccountRepo::new(state.pool.clone()),
        MailboxRepo::new(state.pool.clone()),
    )
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedMailbox {
    pub remote_key: String,
    pub name: String,
    pub role: MailboxRole,
    pub delimiter: Option<String>,
}

impl From<RemoteMailbox> for VerifiedMailbox {
    fn from(mailbox: RemoteMailbox) -> Self {
        Self {
            remote_key: mailbox.remote_key,
            name: mailbox.name,
            role: mailbox.role,
            delimiter: mailbox.delimiter,
        }
    }
}

#[tauri::command]
pub async fn list_accounts(
    state: State<'_, StorageState>,
) -> Result<Vec<AccountView>, CommandError> {
    service(&state).list_accounts().await.map_err(Into::into)
}

#[tauri::command]
pub async fn verify_imap_account(
    request: AccountAddInput,
    state: State<'_, StorageState>,
) -> Result<Vec<VerifiedMailbox>, CommandError> {
    let result = service(&state).verify(&request).await;
    match result {
        Ok(list) => Ok(list.into_iter().map(VerifiedMailbox::from).collect()),
        Err(err) => {
            tracing::warn!(host = %request.imap_host, port = request.imap_port, error = %err, "проверка IMAP-подключения не удалась");
            Err(err.into())
        }
    }
}

#[tauri::command]
pub async fn add_imap_account(
    request: AccountAddInput,
    state: State<'_, StorageState>,
) -> Result<AccountView, CommandError> {
    let result = service(&state).add_account(&request).await;
    match result {
        Ok(view) => {
            tracing::info!(account_id = %view.id, mailboxes = view.mailboxes.len(), "IMAP-аккаунт добавлен");
            Ok(view)
        }
        Err(err) => {
            tracing::warn!(host = %request.imap_host, port = request.imap_port, error = %err, "не удалось добавить IMAP-аккаунт");
            Err(err.into())
        }
    }
}

#[tauri::command]
pub async fn refresh_account_mailboxes(
    id: String,
    state: State<'_, StorageState>,
) -> Result<AccountView, CommandError> {
    match state.sync_router.backend(&id).await? {
        rustmail_core::services::sync_backend::SyncBackend::Imap => service(&state)
            .refresh_mailboxes(&id)
            .await
            .map_err(Into::into),
        rustmail_core::services::sync_backend::SyncBackend::GmailRest => {
            let _guard = super::messages::acquire_sync_lock(&state)?;
            state.sync_router.refresh_labels(&id).await?;
            service(&state)
                .list_accounts()
                .await?
                .into_iter()
                .find(|account| account.id == id)
                .ok_or_else(|| CommandError::new("not_found", "аккаунт не найден"))
        }
    }
}

#[tauri::command]
pub async fn delete_account(
    id: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    let result = service(&state).delete_account(&id).await;
    state.idle_watcher.stop_account(&id);
    match result {
        Ok(()) => {
            tracing::info!(account_id = %id, "аккаунт удалён");
            Ok(())
        }
        Err(err) => {
            tracing::warn!(account_id = %id, error = %err, "не удалось удалить аккаунт");
            Err(err.into())
        }
    }
}
