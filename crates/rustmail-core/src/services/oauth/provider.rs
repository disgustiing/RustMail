//! Конфигурация OAuth-провайдера (docs/oauth-architecture.md §4).
//!
//! Google Desktop Client: `client_id` и `client_secret` задаются разработчиком
//! при сборке через переменные окружения, системный браузер, loopback
//! `http://127.0.0.1:{port}/callback`, PKCE S256.

use crate::error::{CoreError, CoreResult, OAuthError};

pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";

/// Базовые OIDC scopes для проверки личности Google-аккаунта.
/// Gmail REST flow дополнительно запрашивает read-only или write scope.
pub const GOOGLE_SCOPES: &[&str] = &["openid", "email", "profile"];

/// Gmail REST API scope для чтения меток и сообщений.
pub const GOOGLE_GMAIL_READONLY_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
pub const GOOGLE_GMAIL_MODIFY_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

pub const GOOGLE_API_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

/// Переменные окружения времени сборки с Google Desktop OAuth Client.
/// Значения встраиваются в бинарник (`option_env!`) и не попадают в исходники,
/// SQLite, UI и журналы. `client_id` — публичный идентификатор приложения;
/// `client_secret` из Desktop-бинарника извлекаем (RFC 8252 §8.5) и защищённым
/// секретом не является, но token endpoint Google требует его даже для
/// Desktop-клиента.
pub const GOOGLE_CLIENT_ID_ENV: &str = "RUSTMAIL_GOOGLE_CLIENT_ID";
pub const GOOGLE_CLIENT_SECRET_ENV: &str = "RUSTMAIL_GOOGLE_CLIENT_SECRET";

/// Полная конфигурация Google Desktop OAuth Client.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleClientConfig {
    client_id: String,
    client_secret: String,
}

impl std::fmt::Debug for GoogleClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleClientConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .finish()
    }
}

impl GoogleClientConfig {
    pub fn new(client_id: String, client_secret: String) -> Self {
        Self {
            client_id,
            client_secret,
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn client_secret(&self) -> &str {
        &self.client_secret
    }
}

/// Проверка формата client ID (Google: `<digits>-<random>.apps.googleusercontent.com`).
pub fn validate_client_id(value: &str) -> CoreResult<()> {
    let valid_chars = value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    if value.is_empty() || value.len() > 256 || !valid_chars || !value.contains('.') {
        return Err(CoreError::Invalid("некорректный OAuth client ID".into()));
    }
    Ok(())
}

/// Проверка формата `client_secret`: непустая печатаемая ASCII-строка без пробелов.
pub fn validate_client_secret(value: &str) -> CoreResult<()> {
    let valid_chars = value.chars().all(|ch| ch.is_ascii_graphic());
    if value.is_empty() || value.len() > 256 || !valid_chars {
        return Err(CoreError::Invalid(
            "некорректный OAuth client secret".into(),
        ));
    }
    Ok(())
}

/// Собирает конфигурацию из сырых значений. Любое отсутствующее, пустое или
/// некорректное значение — `oauth_not_configured`; частичная конфигурация
/// не принимается. Текст ошибки не содержит значений.
pub fn resolve_google_client_config(
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> CoreResult<GoogleClientConfig> {
    let not_configured = || CoreError::from(OAuthError::NotConfigured);
    let client_id = client_id.map(str::trim).ok_or_else(not_configured)?;
    let client_secret = client_secret.map(str::trim).ok_or_else(not_configured)?;
    validate_client_id(client_id).map_err(|_| not_configured())?;
    validate_client_secret(client_secret).map_err(|_| not_configured())?;
    Ok(GoogleClientConfig::new(
        client_id.to_string(),
        client_secret.to_string(),
    ))
}

/// Конфигурация, встроенная при компиляции через `RUSTMAIL_GOOGLE_CLIENT_ID`
/// и `RUSTMAIL_GOOGLE_CLIENT_SECRET`.
pub fn compiled_google_client_config() -> CoreResult<GoogleClientConfig> {
    resolve_google_client_config(
        option_env!("RUSTMAIL_GOOGLE_CLIENT_ID"),
        option_env!("RUSTMAIL_GOOGLE_CLIENT_SECRET"),
    )
}

/// Задана ли Google OAuth-конфигурация в этой сборке (для UI).
pub fn google_oauth_configured() -> bool {
    compiled_google_client_config().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_ID: &str = "123-abc.apps.googleusercontent.com";
    const TEST_SECRET: &str = "synthetic-test-client-secret";

    #[test]
    fn scopes_are_exactly_the_approved_set() {
        assert_eq!(GOOGLE_SCOPES, &["openid", "email", "profile"]);
        assert!(!GOOGLE_SCOPES
            .iter()
            .any(|scope| scope.contains("googleapis.com")));
    }

    #[test]
    fn client_id_validation_rejects_bad_values() {
        assert!(validate_client_id("123-abc.apps.googleusercontent.com").is_ok());
        assert!(validate_client_id("").is_err());
        assert!(validate_client_id("no-dots").is_err());
        assert!(validate_client_id("bad value.apps.googleusercontent.com").is_err());
        assert!(validate_client_id("bad\r\nvalue.com").is_err());
    }

    #[test]
    fn complete_config_is_resolved_and_trimmed() {
        let config = resolve_google_client_config(
            Some(&format!("  {TEST_ID}\n")),
            Some(&format!(" {TEST_SECRET} ")),
        )
        .unwrap();
        assert_eq!(config.client_id(), TEST_ID);
        assert_eq!(config.client_secret(), TEST_SECRET);
    }

    #[test]
    fn partial_or_invalid_config_is_not_configured() {
        let cases = [
            (None, None),
            (Some(TEST_ID), None),
            (None, Some(TEST_SECRET)),
            (Some(""), Some(TEST_SECRET)),
            (Some(TEST_ID), Some("   ")),
            (Some("no-dots"), Some(TEST_SECRET)),
            (Some(TEST_ID), Some("bad secret")),
        ];
        for (id, secret) in cases {
            let err = resolve_google_client_config(id, secret).unwrap_err();
            assert!(
                matches!(err, CoreError::OAuth(OAuthError::NotConfigured)),
                "{id:?}: {err:?}"
            );
            assert_eq!(
                err.to_string(),
                "ошибка OAuth: OAuth не настроен: не задан client_id"
            );
        }
    }

    #[test]
    fn config_debug_and_errors_never_contain_the_secret() {
        let config = resolve_google_client_config(Some(TEST_ID), Some(TEST_SECRET)).unwrap();
        let debug = format!("{config:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains(TEST_SECRET));

        let err = resolve_google_client_config(Some("no-dots"), Some(TEST_SECRET)).unwrap_err();
        assert!(!err.to_string().contains(TEST_SECRET));
        assert!(!format!("{err:?}").contains(TEST_SECRET));
    }

    #[test]
    fn compiled_config_matches_the_build_environment() {
        let id = option_env!("RUSTMAIL_GOOGLE_CLIENT_ID");
        let secret = option_env!("RUSTMAIL_GOOGLE_CLIENT_SECRET");
        let expected = resolve_google_client_config(id, secret);
        let actual = compiled_google_client_config();
        assert_eq!(actual.is_ok(), expected.is_ok());
        assert_eq!(google_oauth_configured(), expected.is_ok());
        if let (Ok(config), Ok(expected)) = (actual, expected) {
            assert_eq!(config, expected);
            assert_eq!(Some(config.client_id()), id.map(str::trim));
        }
    }
}
