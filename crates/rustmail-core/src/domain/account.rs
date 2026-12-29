//! Аккаунт почтового ящика.

use serde::{Deserialize, Serialize};

/// Фактически подтверждённый Gmail-доступ. Unknown безопасно означает чтение.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GmailPermission {
    Unknown,
    ReadOnly,
    ReadWrite,
}

impl GmailPermission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unknown" => Some(Self::Unknown),
            "read_only" => Some(Self::ReadOnly),
            "read_write" => Some(Self::ReadWrite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(pub i64);

/// Чем аккаунт обслуживается. Gmail не открывает IMAP вообще (см. §6 архитектуры).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Gmail,
    Imap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Oauth2,
    Password,
}

impl AuthKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Oauth2 => "oauth2",
            Self::Password => "password",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "oauth2" => Some(Self::Oauth2),
            "password" => Some(Self::Password),
            _ => None,
        }
    }
}

/// Неизвестное значение `accounts.auth_kind` в базе: чтение не должно
/// молча подменять его парольным сценарием.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownAuthKind(pub String);

impl std::fmt::Display for UnknownAuthKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "неизвестное значение auth_kind: {:?}", self.0)
    }
}

impl std::error::Error for UnknownAuthKind {}

impl TryFrom<String> for AuthKind {
    type Error = UnknownAuthKind;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or(UnknownAuthKind(value))
    }
}

/// Режим защищённого соединения IMAP. Незашифрованный режим намеренно не предусмотрен.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImapSecurity {
    /// Неявный TLS (обычно порт 993).
    Tls,
    /// STARTTLS: соединение начинается открытым, но до аутентификации обязательно
    /// повышается до TLS (обычно порт 143).
    StartTls,
}

impl ImapSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::StartTls => "starttls",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tls" => Some(Self::Tls),
            "starttls" => Some(Self::StartTls),
            _ => None,
        }
    }
}

/// Провайдер OAuth 2.0 (docs/oauth-architecture.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    Google,
}

impl OAuthProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "google" => Some(Self::Google),
            _ => None,
        }
    }
}

/// Статус OAuth-авторизации аккаунта (docs/oauth-architecture.md §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    Active,
    ReauthRequired,
}

impl OAuthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ReauthRequired => "reauth_required",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "reauth_required" => Some(Self::ReauthRequired),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub provider: ProviderKind,
    pub auth: AuthKind,
    pub email: String,
    pub display_name: String,
}

/// Префикс ключей OAuth-секретов в SecretStore. Не пересекается с парольными
/// (`rustmail-account:*`, `rustmail-smtp:*`).
pub const OAUTH_SECRET_PREFIX: &str = "rustmail-oauth";

/// Ключ refresh token версии `version` для аккаунта.
pub fn oauth_secret_ref(account_id: &str, version: i64) -> String {
    format!("{OAUTH_SECRET_PREFIX}:{account_id}:v{version}")
}

/// Ключ версии `version` принадлежит этому аккаунту и является корректной
/// канонической ссылкой OAuth-секрета.
pub fn is_owned_oauth_secret_ref(account_id: &str, secret_ref: &str, version: i64) -> bool {
    version >= 1 && secret_ref == oauth_secret_ref(account_id, version)
}

/// Проверка ссылки без известной версии (очередь удаления): ключ должен иметь
/// вид `rustmail-oauth:{account_id}:v{n}`, n >= 1.
pub fn is_owned_oauth_secret_key(account_id: &str, secret_ref: &str) -> bool {
    let prefix = format!("{OAUTH_SECRET_PREFIX}:{account_id}:v");
    secret_ref
        .strip_prefix(&prefix)
        .and_then(|rest| rest.parse::<i64>().ok())
        .is_some_and(|version| is_owned_oauth_secret_ref(account_id, secret_ref, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_secret_key_belongs_only_to_own_account() {
        assert!(is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-oauth:acc-1:v1"
        ));
        assert!(is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-oauth:acc-1:v12"
        ));
        assert!(!is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-oauth:acc-2:v1"
        ));
        assert!(!is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-oauth:acc-1:v0"
        ));
        assert!(!is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-oauth:acc-1:v01"
        ));
        assert!(!is_owned_oauth_secret_key(
            "acc-1",
            "rustmail-account:acc-1"
        ));
        assert!(!is_owned_oauth_secret_key("acc-1", "rustmail:acc-1"));
        assert!(!is_owned_oauth_secret_ref(
            "acc-1",
            "rustmail-oauth:acc-1:v2",
            1
        ));
    }

    #[test]
    fn provider_serializes_as_snake_case() {
        let json = serde_json::to_string(&ProviderKind::Gmail).unwrap();
        assert_eq!(json, "\"gmail\"");
    }

    #[test]
    fn auth_kind_round_trips_and_rejects_unknown() {
        for kind in [AuthKind::Password, AuthKind::Oauth2] {
            assert_eq!(AuthKind::parse(kind.as_str()), Some(kind));
            assert_eq!(AuthKind::try_from(kind.as_str().to_string()), Ok(kind));
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
        }
        assert_eq!(AuthKind::parse("kerberos"), None);
        let err = AuthKind::try_from("kerberos".to_string()).unwrap_err();
        assert!(err.to_string().contains("kerberos"));
    }
}
