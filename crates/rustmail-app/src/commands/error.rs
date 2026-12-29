//! Формат ошибки IPC: `{ code, message }`. Наружу не уходят SQL, URL и трейсы.

use rustmail_core::CoreError;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
}

impl CommandError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<CoreError> for CommandError {
    fn from(err: CoreError) -> Self {
        let (code, message) = match &err {
            CoreError::Database(_) | CoreError::Migration(_) | CoreError::Storage(_) => {
                ("storage_error", "ошибка локального хранилища".to_string())
            }
            CoreError::InvalidSha256(_) => (
                "invalid_input",
                "некорректный идентификатор блоба".to_string(),
            ),
            CoreError::BlobCorrupted(_) => (
                "storage_error",
                "файл локального хранилища повреждён".to_string(),
            ),
            CoreError::BlobUnavailable(_) => (
                "storage_error",
                "файл локального хранилища временно недоступен, повторите операцию".to_string(),
            ),
            CoreError::Integrity(_) => (
                "storage_error",
                "нарушение целостности локальных данных".to_string(),
            ),
            CoreError::Invalid(_) => ("invalid_input", err.to_string()),
            CoreError::Unsupported(_) => ("unsupported", err.to_string()),
            CoreError::NotFound(_) => ("not_found", "аккаунт не найден".to_string()),
            CoreError::Secret(_) => (
                "secret_error",
                "не удалось сохранить или удалить учётные данные в хранилище Windows".to_string(),
            ),
            CoreError::Connection(_) => (
                "connection_error",
                "не удалось подключиться к почтовому серверу".to_string(),
            ),
            CoreError::Tls(_) => (
                "tls_error",
                "не удалось установить защищённое соединение с сервером".to_string(),
            ),
            CoreError::Authentication(_) => (
                "auth_error",
                "сервер отклонил имя пользователя или пароль".to_string(),
            ),
            CoreError::Protocol(_) => (
                "protocol_error",
                "почтовый сервер вернул неожиданный ответ".to_string(),
            ),
            CoreError::OAuth(oauth) => (oauth.code(), oauth.to_string()),
            CoreError::GmailApi(gmail) => (gmail.code(), gmail.to_string()),
        };
        Self::new(code, message)
    }
}

#[cfg(test)]
mod gmail_error_tests {
    use super::*;
    use rustmail_core::error::GmailFailure;

    #[test]
    fn disabled_gmail_api_has_safe_actionable_ipc_error() {
        let error = CommandError::from(CoreError::GmailApi(GmailFailure::ApiDisabled));
        assert_eq!(error.code, "gmail_api_disabled");
        assert!(error.message.contains("Google Cloud"));
        assert!(!error.message.contains("@"));
    }
}
