//! Минимальные IPC-команды Google OAuth: статус compile-time конфигурации,
//! запуск входа и отмена попытки. Токены и authorization URL во frontend не
//! возвращаются; результат приходит событием `google-login-finished`.
//! Client ID и Client Secret из UI не задаются и не возвращаются.

use serde::Serialize;
use tauri::State;

use super::CommandError;
use crate::setup::StorageState;

/// Статус Google OAuth в этой сборке. Публичный client ID и secret в UI не
/// передаются: пользователь только видит, доступно ли подключение.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleOAuthConfigView {
    pub configured: bool,
}

impl GoogleOAuthConfigView {
    pub fn from_configured(configured: bool) -> Self {
        Self { configured }
    }
}

#[tauri::command]
pub async fn get_google_oauth_config() -> Result<GoogleOAuthConfigView, CommandError> {
    Ok(GoogleOAuthConfigView::from_configured(
        rustmail_core::services::oauth::provider::google_oauth_configured(),
    ))
}

#[tauri::command]
pub async fn start_google_login(
    state: State<'_, StorageState>,
) -> Result<crate::oauth::GoogleLoginStarted, CommandError> {
    Ok(state.oauth.start().await?)
}

/// Повторное согласие существующего Google-аккаунта на чтение Gmail через
/// loopback flow с полным набором OIDC + `gmail.readonly`.
#[tauri::command]
pub async fn start_google_gmail_consent(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<crate::oauth::GoogleLoginStarted, CommandError> {
    Ok(state.oauth.start_consent(account_id).await?)
}

#[tauri::command]
pub async fn start_google_gmail_write_consent(
    account_id: String,
    state: State<'_, StorageState>,
) -> Result<crate::oauth::GoogleLoginStarted, CommandError> {
    Ok(state.oauth.start_write_consent(account_id).await?)
}

#[tauri::command]
pub async fn cancel_google_login(
    state: State<'_, StorageState>,
    attempt_id: u64,
) -> Result<bool, CommandError> {
    Ok(state.oauth.cancel(attempt_id).await)
}
