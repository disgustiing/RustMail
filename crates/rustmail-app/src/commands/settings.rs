//! IPC-команды глобальных настроек приватности (этап 6.7.1).
//!
//! Настройки лежат в существующей таблице `settings`; команды только
//! читают и сохраняют их, не меняя сетевую политику отписки и изображений.

use rustmail_core::adapters::sqlite::settings::SettingsRepo;
use rustmail_core::services::settings::{self, AppSettings};
use tauri::State;

use super::CommandError;
use crate::setup::StorageState;

#[tauri::command]
pub async fn get_app_settings(state: State<'_, StorageState>) -> Result<AppSettings, CommandError> {
    let repo = SettingsRepo::new(state.pool.clone());
    Ok(settings::load(&repo).await?)
}

/// Сохраняет настройки и возвращает нормализованные значения из хранилища.
#[tauri::command]
pub async fn set_app_settings(
    state: State<'_, StorageState>,
    settings: AppSettings,
) -> Result<AppSettings, CommandError> {
    let repo = SettingsRepo::new(state.pool.clone());
    settings::save(&repo, &settings).await?;
    Ok(settings::load(&repo).await?)
}

/// Диагностическая команда: отправляет тестовое системное уведомление тем же
/// путём Windows Toast, что и реальные письма, не читая почту и не меняя
/// счётчики и настройки.
#[tauri::command]
pub async fn send_test_notification(app: tauri::AppHandle) -> Result<(), CommandError> {
    let app_id = app.config().identifier.clone();
    send_test_notification_via(app_id, crate::notifications::show_toast_text).await
}

pub(crate) async fn send_test_notification_via<F>(
    app_id: String,
    show: F,
) -> Result<(), CommandError>
where
    F: FnOnce(&str, &str, &str) -> Result<(), String> + Send + 'static,
{
    let joined = tauri::async_runtime::spawn_blocking(move || {
        crate::notifications::send_test_notification_with(&app_id, show)
    })
    .await;
    match joined {
        Ok(result) => test_notification_result(result),
        Err(err) => {
            tracing::warn!(error = %err, "задача тестового уведомления прервана");
            Err(CommandError::new(
                "notification_error",
                "задача отправки уведомления прервана",
            ))
        }
    }
}

pub(crate) fn test_notification_result(result: Result<(), String>) -> Result<(), CommandError> {
    result.map_err(|err| {
        tracing::warn!(error = %err, "тестовое системное уведомление не отправлено");
        CommandError::new(
            "notification_error",
            format!("системные уведомления Windows вернули ошибку: {err}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rustmail_core::adapters::sqlite::settings::SettingsRepo;
    use rustmail_core::adapters::sqlite::{AccountRecord, AccountRepo};
    use rustmail_core::db::open_and_migrate;
    use rustmail_core::services::notifications::NewMailEvent;
    use rustmail_core::services::settings as settings_service;

    use super::*;
    use crate::notifications::{TEST_NOTIFICATION_BODY, TEST_NOTIFICATION_TITLE};

    fn sample_account() -> AccountRecord {
        AccountRecord {
            id: "test-account".to_string(),
            email: "test@example.com".to_string(),
            display_name: None,
            kind: "imap".to_string(),
            auth_kind: rustmail_core::domain::account::AuthKind::Password,
            username: "test".to_string(),
            secret_ref: "rustmail:test".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
            smtp_username: None,
            smtp_secret_ref: None,
            smtp_auth: None,
            gmail_history_id: None,
            gmail_history_synced_at: None,
            gmail_full_sync_at: None,
            server_saves_sent: None,
            sync_interval_s: 300,
            is_enabled: true,
            created_at: 1,
            updated_at: 1,
            oauth_provider: None,
            oauth_subject: None,
            oauth_secret_ref: None,
            oauth_secret_version: None,
            oauth_status: rustmail_core::domain::account::OAuthStatus::Active,
        }
    }

    #[tokio::test]
    async fn test_notification_command_invokes_backend_with_expected_texts() {
        let calls: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = calls.clone();
        let result = send_test_notification_via(
            "app.rustmail.desktop".to_string(),
            move |app_id, title, body| {
                sink.lock().unwrap().push((
                    app_id.to_string(),
                    title.to_string(),
                    body.to_string(),
                ));
                Ok(())
            },
        )
        .await;
        assert!(result.is_ok());
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "app.rustmail.desktop");
        assert_eq!(recorded[0].1, TEST_NOTIFICATION_TITLE);
        assert_eq!(recorded[0].2, TEST_NOTIFICATION_BODY);
    }

    #[tokio::test]
    async fn test_notification_command_reports_windows_api_error() {
        let result = send_test_notification_via("app.rustmail.desktop".to_string(), |_, _, _| {
            Err("ToastNotification.Show: отказ".to_string())
        })
        .await;
        let err = result.expect_err("ошибка Windows API должна вернуться пользователю");
        assert_eq!(err.code, "notification_error");
        assert!(err.message.contains("ToastNotification.Show: отказ"));
    }

    #[tokio::test]
    async fn test_notification_result_maps_success_to_ok() {
        assert!(test_notification_result(Ok(())).is_ok());
    }

    #[tokio::test]
    async fn test_notification_does_not_touch_mail_data() {
        let dir = std::env::temp_dir().join(format!(
            "rustmail-test-notification-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pool = open_and_migrate(&dir.join("rustmail.db")).await.unwrap();
        let accounts = AccountRepo::new(pool.clone());
        accounts.create(&sample_account()).await.unwrap();
        let before_accounts = accounts.list().await.unwrap();
        let settings_before = settings_service::load(&SettingsRepo::new(pool.clone()))
            .await
            .unwrap();

        let result =
            send_test_notification_via("app.rustmail.desktop".to_string(), |_, _, _| Ok(())).await;
        assert!(result.is_ok());

        let after_accounts = accounts.list().await.unwrap();
        let settings_after = settings_service::load(&SettingsRepo::new(pool.clone()))
            .await
            .unwrap();
        assert_eq!(before_accounts, after_accounts);
        assert_eq!(settings_before, settings_after);

        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reminder_events_keep_their_own_texts() {
        // Механизм реальных уведомлений по-прежнему берёт заголовок из события,
        // а тестовое уведомление использует собственные константы.
        let event = NewMailEvent {
            account_id: "acc".to_string(),
            account_email: "user@example.com".to_string(),
            new_count: 1,
        };
        assert_ne!(event.title(), TEST_NOTIFICATION_TITLE);
        assert_ne!(event.body(), TEST_NOTIFICATION_BODY);
    }
}
