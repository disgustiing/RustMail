//! IPC-команды отправки писем и SMTP-настроек аккаунта.

use std::sync::Arc;

use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRepo};
use rustmail_core::adapters::{ImapClient, SmtpTransport};
use rustmail_core::services::accounts::{AccountService, AccountView, SmtpSettingsInput};
use rustmail_core::services::mail_send::{
    refresh_after_send, MailSendService, OutgoingInput, SendReport, SentCopy,
};
use tauri::{AppHandle, Emitter, State};

use std::time::Instant;

use rustmail_core::services::sync_coordinator::SyncSource;

use super::messages::sync_service;
use super::{AccountSynced, CommandError};
use crate::setup::StorageState;

fn send_service(state: &StorageState) -> MailSendService {
    MailSendService {
        transport: Arc::new(SmtpTransport),
        secrets: state.secrets.clone(),
        accounts: AccountRepo::new(state.pool.clone()),
        mailboxes: MailboxRepo::new(state.pool.clone()),
        append: state.appender.clone(),
    }
}

fn account_service(state: &StorageState) -> AccountService {
    AccountService::new(
        state.probe.clone(),
        state.secrets.clone(),
        AccountRepo::new(state.pool.clone()),
        MailboxRepo::new(state.pool.clone()),
    )
}

#[tauri::command]
pub async fn set_smtp_settings(
    account_id: String,
    request: SmtpSettingsInput,
    state: State<'_, StorageState>,
) -> Result<AccountView, CommandError> {
    let result = account_service(&state)
        .set_smtp_settings(&account_id, &request)
        .await;
    match result {
        Ok(view) => {
            tracing::info!(account_id = %account_id, host = %request.host, port = request.port, "SMTP-настройки сохранены");
            Ok(view)
        }
        Err(err) => {
            tracing::warn!(account_id = %account_id, error = %err, "не удалось сохранить SMTP-настройки");
            Err(err.into())
        }
    }
}

#[tauri::command]
pub async fn verify_smtp_settings(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<(), CommandError> {
    let service = send_service(&state);
    let result = async {
        let (config, credentials) = service.smtp_setup(&account_id).await?;
        service.transport.verify(&config, &credentials).await
    }
    .await;
    match result {
        Ok(()) => Ok(()),
        Err(err) => {
            tracing::warn!(account_id = %account_id, error = %err, "проверка SMTP-подключения не удалась");
            Err(err.into())
        }
    }
}

#[tauri::command]
pub async fn send_message(
    request: OutgoingInput,
    draft_id: Option<String>,
    app: AppHandle,
    state: State<'_, StorageState>,
) -> Result<SendReport, CommandError> {
    let command_started = Instant::now();
    let mut request = request;
    let record = AccountRepo::new(state.pool.clone())
        .get(&request.account_id)
        .await?
        .ok_or_else(|| CommandError::new("not_found", "аккаунт не найден"))?;
    let is_gmail = rustmail_core::services::sync_backend::backend_for(&record)?
        == rustmail_core::services::sync_backend::SyncBackend::GmailRest;
    let imap_drafts = super::drafts::draft_service_for(&state);
    if !is_gmail {
        if let Some(id) = draft_id.as_deref() {
            imap_drafts.begin_send(id, &request.account_id).await?;
        }
    }
    // Read attachments after claiming the draft. Concurrent autosave and
    // attachment writes are rejected by the repository at this point.
    let attachment_result: Result<(), CommandError> = async {
        if let Some(draft_id) = draft_id.as_deref() {
            let service = super::drafts::attachment_service(&state);
            for attachment in service.list(draft_id).await? {
                let content = state
                    .blobs
                    .get(&attachment.blob_sha256)
                    .map_err(CommandError::from)?;
                if content.is_empty() && attachment.size > 0 {
                    return Err(CommandError::new(
                        "blob_missing",
                        format!("файл вложения недоступен: {}", attachment.file_name),
                    ));
                }
                request
                    .attachments
                    .push(rustmail_core::ports::mail::OutboundAttachment {
                        file_name: attachment.file_name,
                        mime_type: attachment.mime_type,
                        content,
                    });
            }
        }
        Ok(())
    }
    .await;
    if let Err(err) = attachment_result {
        if !is_gmail {
            if let Some(id) = draft_id.as_deref() {
                imap_drafts
                    .record_send_result(id, rustmail_core::domain::draft::DraftSendState::Active)
                    .await?;
            }
        }
        return Err(err);
    }
    let result = if is_gmail {
        state.gmail.send_message(&request).await
    } else {
        send_service(&state).send(&request).await
    };
    match &result {
        Ok(SendReport::Sent { message_id, copy }) => {
            tracing::info!(account_id = %request.account_id, message_id = %message_id, ?copy, backend = if is_gmail { "gmail_rest" } else { "smtp" }, "письмо отправлено");
        }
        Ok(SendReport::Indeterminate { message_id, .. }) => {
            tracing::warn!(account_id = %request.account_id, message_id = %message_id, backend = if is_gmail { "gmail_rest" } else { "smtp" }, "результат отправки неопределён");
        }
        Err(err) => {
            tracing::warn!(account_id = %request.account_id, error = %err, "письмо не отправлено");
        }
    }
    if !is_gmail {
        if let Some(id) = draft_id.as_deref() {
            use rustmail_core::domain::draft::DraftSendState;
            let next = match &result {
                Ok(SendReport::Sent { .. }) => DraftSendState::SentPendingCleanup,
                Ok(SendReport::Indeterminate { .. }) => DraftSendState::Indeterminate,
                Err(_) => DraftSendState::Active,
            };
            if let Err(err) = imap_drafts.record_send_result(id, next).await {
                tracing::error!(draft_id = id, error = %err, "состояние отправки черновика не сохранено");
                // The persisted `sending` state blocks a repeat after a crash
                // or database failure. Return the transport outcome below.
            }
        }
    }
    let report = result?;
    // Черновик удаляется только при подтверждённой отправке (Sent). При
    // ошибке, неопределённом результате или ошибке удаления черновик
    // остаётся доступным локально.
    if matches!(&report, SendReport::Sent { .. }) {
        if let Some(draft_id) = draft_id.as_deref() {
            let deleted = if is_gmail {
                state.gmail.delete_draft(draft_id).await
            } else {
                imap_drafts.delete(draft_id).await
            };
            match deleted {
                Ok(()) => tracing::info!(draft_id, "черновик удалён после отправки"),
                Err(err) => tracing::warn!(
                    draft_id,
                    error = %err,
                    "письмо отправлено, но черновик не удалён"
                ),
            }
        }
    }
    if matches!(
        &report,
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        }
    ) {
        // Обновление аккаунта не блокирует ответ на отправку: письмо уже
        // передано SMTP и подтверждено APPEND. Задача одна, использует ту же
        // блокировку синхронизации, что и ручное обновление.
        let sync = sync_service(&state);
        let router = state.sync_router.clone();
        let coordinator = state.sync.clone();
        let emitter = app.clone();
        let account_id = request.account_id.clone();
        let refresh_report = report.clone();
        tauri::async_runtime::spawn(async move {
            let refresh_started = Instant::now();
            let Some(guard) = coordinator.try_acquire(SyncSource::Manual) else {
                tracing::warn!(
                    account_id = %account_id,
                    "синхронизация уже выполняется; локальное обновление после отправки пропущено"
                );
                return;
            };
            let outcome = if is_gmail {
                match router.sync_gmail(&account_id).await {
                    Ok(summary) => {
                        tracing::info!(
                            account_id = %account_id,
                            refresh_after_send_ms = refresh_started.elapsed().as_millis() as u64,
                            mode = %summary.mode,
                            added = summary.added,
                            updated = summary.updated,
                            "локальное состояние Gmail обновлено после отправки"
                        );
                        None
                    }
                    Err(err) => {
                        tracing::warn!(
                            account_id = %account_id,
                            refresh_after_send_ms = refresh_started.elapsed().as_millis() as u64,
                            error = %err,
                            "отправка выполнена, но Gmail-синхронизация не удалась"
                        );
                        None
                    }
                }
            } else {
                refresh_after_send(&sync, &account_id, &refresh_report, |_| {}).await
            };
            let refresh_after_send_ms = refresh_started.elapsed().as_millis() as u64;
            match outcome {
                Some(Ok(summary)) => tracing::info!(
                    account_id = %account_id,
                    refresh_after_send_ms,
                    folders = summary.folders_total,
                    stored = summary.stored,
                    "локальное состояние обновлено после отправки"
                ),
                Some(Err(err)) => tracing::warn!(
                    account_id = %account_id,
                    refresh_after_send_ms,
                    error = %err,
                    "отправка выполнена, но локальное состояние не обновлено"
                ),
                None => {}
            }
            drop(guard);
            if let Err(err) = emitter.emit(
                "account-synced",
                AccountSynced {
                    account_id: account_id.clone(),
                },
            ) {
                tracing::warn!(error = %err, "не удалось отправить событие обновления аккаунта");
            }
        });
    }
    tracing::info!(
        target: "rustmail::perf",
        send_message_total_ms = command_started.elapsed().as_millis() as u64,
        "команда отправки завершена (обновление после отправки выполняется в фоне)"
    );
    Ok(report)
}

#[allow(dead_code)]
fn _imap_client_marker() -> ImapClient {
    ImapClient::new()
}
