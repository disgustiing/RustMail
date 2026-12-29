//! OAuth 2.0 инфраструктура: Google Desktop Public Client (Authorization Code + PKCE S256).
//!
//! Протокол и PKCE реализует библиотека `oauth2` 5.0.0 (ADR 0003);
//! здесь — транспорт поверх HTTPS-адаптера RustMail, loopback callback,
//! token manager и поток подключения аккаунта.

pub mod callback;
pub mod flow;
pub mod google;
pub mod http_client;
pub mod provider;
pub mod token_manager;

use std::future::Future;
use std::pin::Pin;

/// Набор токенов, полученный от authorization server.
/// `Debug` намеренно не печатает значения токенов.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Scopes из ответа token endpoint; `None` не подтверждает права.
    pub granted_scopes: Option<Vec<String>>,
    /// Unix-время истечения access token (секунды), если сервер вернул `expires_in`.
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .field("scopes_reported", &self.granted_scopes.is_some())
            .finish()
    }
}

/// Ошибки обмена/обновления токенов (без секретов и URL).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("сервер отклонил refresh token (invalid_grant)")]
    InvalidGrant,
    #[error("пользователь отклонил доступ")]
    Denied,
    #[error("сервер авторизации недоступен")]
    Unavailable,
    #[error("некорректный ответ сервера авторизации")]
    Protocol,
    #[error("OAuth не настроен")]
    NotConfigured,
}

/// Внутренняя категория отказа token endpoint (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenDiagnostics {
    /// `invalid_grant`, `invalid_client`, `invalid_request`, `unauthorized_client`,
    /// `unsupported_grant_type`, `invalid_scope`, `access_denied`, `network`,
    /// `timeout`, `http_status`, `invalid_response` или `protocol`.
    pub category: &'static str,
    pub http_status: Option<u16>,
    pub oauth_error: Option<String>,
    pub description: Option<String>,
}

impl TokenDiagnostics {
    pub fn category(category: &'static str) -> Self {
        Self {
            category,
            http_status: None,
            oauth_error: None,
            description: None,
        }
    }

    pub fn failure(self, kind: TokenError) -> TokenFailure {
        TokenFailure {
            kind,
            diagnostics: Some(self),
        }
    }
}

/// Отказ обмена/обновления: категория `kind` и безопасная диагностика.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenFailure {
    pub kind: TokenError,
    pub diagnostics: Option<TokenDiagnostics>,
}

impl TokenFailure {
    pub fn kind(kind: TokenError) -> Self {
        Self {
            kind,
            diagnostics: None,
        }
    }
}

impl From<TokenError> for TokenFailure {
    fn from(kind: TokenError) -> Self {
        Self::kind(kind)
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Бэкенд OAuth-провайдера. Продакшн-реализация — `google::GoogleOAuth`
/// (библиотека `oauth2` 5.0.0 + `http_client::RustmailOAuthHttp`); тесты
/// подставляют свой бэкенд без настоящего Google.
pub trait OAuthBackend: Send + Sync {
    /// Публичный OAuth client ID этой сборки; пустая/некорректная строка
    /// означает, что OAuth не настроен (`oauth_not_configured`).
    fn client_id(&self) -> &str;

    /// Обмен authorization code (с PKCE verifier) на токены.
    fn exchange_code<'a>(
        &'a self,
        code: &'a str,
        verifier: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<TokenSet, TokenFailure>>;

    /// Обновление access token по refresh token.
    fn refresh<'a>(&'a self, refresh_token: &'a str)
        -> BoxFuture<'a, Result<TokenSet, TokenError>>;

    /// Подтверждённая личность владельца токена (OIDC userinfo): стабильный
    /// `subject` провайдера и проверенный email.
    fn user_identity<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, Result<UserIdentity, TokenFailure>>;
}

/// Личность Google-аккаунта из OIDC userinfo.
///
/// `subject` — стабильный OIDC `sub`: ключ идентификации аккаунта в
/// `accounts.oauth_subject`. `email` — отображаемый адрес; он может меняться
/// у провайдера и не используется как идентификатор.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserIdentity {
    pub subject: String,
    pub email: String,
}

/// Текущее Unix-время в секундах.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
