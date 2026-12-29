//! Ошибки ядра. Один тип на все слои: наружу через IPC уходит код и текст,
//! внутренние детали (SQL, URL, пути) остаются в логах и сообщениях ядра.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("ошибка базы данных: {0}")]
    Database(#[from] sqlx::Error),

    #[error("ошибка миграции базы данных: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    #[error("ошибка файлового хранилища: {0}")]
    Storage(String),

    #[error("некорректный SHA-256: {0}")]
    InvalidSha256(String),

    #[error("повреждённый блоб: {0}")]
    BlobCorrupted(String),

    #[error("блоб временно недоступен: {0}")]
    BlobUnavailable(String),

    #[error("нарушение целостности данных: {0}")]
    Integrity(String),

    #[error("некорректные данные: {0}")]
    Invalid(String),

    #[error("не поддерживается на этом этапе: {0}")]
    Unsupported(&'static str),

    #[error("не найдено: {0}")]
    NotFound(String),

    #[error("ошибка хранилища секретов: {0}")]
    Secret(String),

    #[error("ошибка подключения: {0}")]
    Connection(String),

    #[error("ошибка защищённого соединения: {0}")]
    Tls(String),

    #[error("ошибка аутентификации: {0}")]
    Authentication(String),

    #[error("ошибка протокола почтового сервера: {0}")]
    Protocol(String),

    #[error("ошибка OAuth: {0}")]
    OAuth(#[from] OAuthError),

    #[error("ошибка Gmail API: {0}")]
    GmailApi(#[from] GmailFailure),
}

/// Безопасная причина отказа Gmail API. Текст ответа Google сюда не попадает.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum GmailFailure {
    #[error("Gmail API не включён в Google Cloud проекте OAuth-клиента")]
    ApiDisabled,
    #[error("политика организации запрещает доступ приложения к Gmail")]
    DomainPolicy,
    #[error("дневная квота Gmail API исчерпана")]
    DailyLimit,
    #[error("лимит запросов Gmail API временно превышен")]
    RateLimit,
    #[error("Gmail API временно недоступен; повторите операцию позже")]
    Unavailable,
    #[error("Google отказал в доступе к Gmail API; проверьте разрешения и настройки проекта")]
    AccessDenied,
}

impl GmailFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::ApiDisabled => "gmail_api_disabled",
            Self::DomainPolicy => "gmail_domain_policy",
            Self::DailyLimit => "gmail_daily_limit",
            Self::RateLimit => "gmail_rate_limit",
            Self::Unavailable => "gmail_unavailable",
            Self::AccessDenied => "gmail_access_denied",
        }
    }
}

/// Безопасная диагностика отказа token endpoint: только HTTP status, код
/// OAuth-ошибки, короткое описание Google и категория RustMail. Код
/// авторизации, токены, verifier, state и тело ответа сюда не попадают.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthFailureInfo {
    pub category: &'static str,
    pub http_status: Option<u16>,
    pub oauth_error: Option<String>,
    pub description: Option<String>,
}

impl OAuthFailureInfo {
    pub fn details(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(status) = self.http_status {
            parts.push(format!("HTTP {status}"));
        }
        match &self.oauth_error {
            Some(code) => parts.push(code.clone()),
            None => parts.push(self.category.to_string()),
        }
        if let Some(description) = &self.description {
            parts.push(description.clone());
        }
        parts.join(", ")
    }
}

/// Ошибки OAuth 2.0 (docs/oauth-architecture.md §18). Стабильные коды уходят
/// в IPC; токены, коды авторизации и URL в текст ошибки не попадают.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OAuthError {
    #[error("OAuth не настроен: не задан client_id")]
    NotConfigured,
    #[error("пользователь отклонил доступ")]
    Denied,
    #[error("авторизация отменена")]
    Cancelled,
    #[error("истекло время ожидания авторизации")]
    Timeout,
    #[error("несовпадение параметра state")]
    StateMismatch,
    #[error("некорректный OAuth callback")]
    CallbackInvalid,
    #[error("не удалось обменять код авторизации на токены")]
    ExchangeFailed,
    #[error("не удалось обменять код авторизации на токены ({})", .0.details())]
    ExchangeRejected(Box<OAuthFailureInfo>),
    #[error("сервер авторизации недоступен")]
    Unavailable,
    #[error("сервер авторизации недоступен ({})", .0.details())]
    UnavailableRejected(Box<OAuthFailureInfo>),
    #[error("требуется повторная авторизация")]
    ReauthRequired,
    #[error("не удалось сохранить OAuth-секрет")]
    Storage,
    #[error("авторизация уже выполняется")]
    InProgress,
    #[error("не удалось открыть системный браузер")]
    OpenFailed,
    #[error("нужно разрешить доступ к Gmail")]
    GmailScopeRequired,
    #[error("Google не подтвердил разрешение изменять почту Gmail")]
    GmailWriteScopeRequired,
    #[error("Google не выдал новый ключ длительного доступа; режим изменения не включён")]
    GmailWriteRefreshRequired,
}

impl OAuthError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured => "oauth_not_configured",
            Self::Denied => "oauth_denied",
            Self::Cancelled => "oauth_cancelled",
            Self::Timeout => "oauth_timeout",
            Self::StateMismatch => "oauth_state_mismatch",
            Self::CallbackInvalid => "oauth_callback_invalid",
            Self::ExchangeFailed | Self::ExchangeRejected(_) => "oauth_exchange_failed",
            Self::Unavailable | Self::UnavailableRejected(_) => "oauth_exchange_failed",
            Self::ReauthRequired => "oauth_reauth_required",
            Self::Storage => "oauth_storage_failed",
            Self::InProgress => "oauth_in_progress",
            Self::OpenFailed => "oauth_browser_failed",
            Self::GmailScopeRequired => "oauth_gmail_scope_required",
            Self::GmailWriteScopeRequired => "oauth_gmail_write_scope_required",
            Self::GmailWriteRefreshRequired => "oauth_gmail_write_refresh_required",
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_message_is_human_readable() {
        let err = CoreError::Invalid("пустой адрес".to_string());
        assert_eq!(err.to_string(), "некорректные данные: пустой адрес");
    }

    #[test]
    fn oauth_exchange_rejected_reports_status_code_and_description() {
        use crate::services::oauth::{TokenDiagnostics, TokenError, TokenFailure};
        let err = crate::services::oauth::flow::map_exchange_failure_for_test(TokenFailure {
            kind: TokenError::InvalidGrant,
            diagnostics: Some(TokenDiagnostics {
                category: "invalid_grant",
                http_status: Some(400),
                oauth_error: Some("invalid_grant".to_string()),
                description: Some("Malformed auth code.".to_string()),
            }),
        });
        let message = err.to_string();
        assert!(message.contains("HTTP 400"), "{message}");
        assert!(message.contains("invalid_grant"), "{message}");
        assert!(message.contains("Malformed auth code."), "{message}");
        assert!(!message.contains("authorization_code"), "{message}");
        let super::CoreError::OAuth(oauth) = &err else {
            panic!("expected OAuth");
        };
        assert_eq!(oauth.code(), "oauth_exchange_failed");

        let network = crate::services::oauth::flow::map_exchange_failure_for_test(TokenFailure {
            kind: TokenError::Unavailable,
            diagnostics: Some(TokenDiagnostics {
                category: "network",
                http_status: None,
                oauth_error: None,
                description: None,
            }),
        });
        let message = network.to_string();
        assert!(
            message.contains("сервер авторизации недоступен"),
            "{message}"
        );
        assert!(message.contains("network"), "{message}");
        let super::CoreError::OAuth(oauth) = &network else {
            panic!("expected OAuth");
        };
        assert_eq!(oauth.code(), "oauth_exchange_failed");
    }
}
