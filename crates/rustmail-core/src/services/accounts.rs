//! Управление IMAP-аккаунтами: проверка подключения, добавление, удаление.
//!
//! Пароль никогда не пишется в SQLite и не возвращается наружу: он сохраняется
//! в SecretStore под ключом `rustmail:<account_id>`, а в БД лежит только ссылка.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::adapters::sqlite::{AccountRecord, AccountRepo, MailboxRepo, NewMailbox};
use crate::domain::account::{AuthKind, ImapSecurity};
use crate::domain::mailbox::{resolve_archive_index, resolve_drafts_index, MailboxRole};
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{ImapCredentials, ImapEndpoint, ImapProbe, RemoteMailbox};
use crate::ports::SecretStore;

/// Ввод формы добавления аккаунта. Пароль живёт только в памяти процесса.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountAddInput {
    pub display_name: String,
    pub email: String,
    pub imap_host: String,
    pub imap_port: u16,
    /// "tls" или "starttls".
    pub imap_security: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for AccountAddInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountAddInput")
            .field("display_name", &self.display_name)
            .field("email", &self.email)
            .field("imap_host", &self.imap_host)
            .field("imap_port", &self.imap_port)
            .field("imap_security", &self.imap_security)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxView {
    pub id: i64,
    pub remote_key: String,
    pub name: String,
    pub role: MailboxRole,
    pub delimiter: Option<String>,
    pub total_count: i64,
    pub unread_count: i64,
}

/// Настройки SMTP, видимые во frontend: без пароля, только признак наличия секрета.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpSettingsView {
    pub host: String,
    pub port: u16,
    /// "tls" (implicit TLS) или "starttls".
    pub security: String,
    pub username: String,
    pub auth_kind: String,
    pub has_password: bool,
}

/// Ввод SMTP-настроек аккаунта. Пустой `password` оставляет сохранённый секрет.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpSettingsInput {
    pub host: String,
    pub port: u16,
    pub security: String,
    pub username: String,
    #[serde(default)]
    pub password: String,
}

impl std::fmt::Debug for SmtpSettingsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSettingsInput")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Ключ SMTP-секрета в SecretStore (отдельно от IMAP-секрета аккаунта).
pub fn smtp_secret_ref(account_id: &str) -> String {
    format!("rustmail-smtp:{account_id}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub id: String,
    pub backend: String,
    pub gmail_permission: crate::domain::account::GmailPermission,
    pub email: String,
    pub display_name: Option<String>,
    pub username: String,
    pub auth_kind: AuthKind,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: ImapSecurity,
    pub smtp: Option<SmtpSettingsView>,
    pub is_enabled: bool,
    pub mailboxes: Vec<MailboxView>,
}

pub struct AccountService {
    probe: Arc<dyn ImapProbe>,
    secrets: Arc<dyn SecretStore>,
    accounts: AccountRepo,
    mailboxes: MailboxRepo,
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host
        .bytes()
        .any(|b| b.is_ascii_control() || b == b' ' || b == b'@' || b == b'/' || b == b'\\')
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.chars().count() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
    })
}

fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && valid_host(domain)
        && !email.bytes().any(|b| b.is_ascii_control() || b == b' ')
}

impl AccountService {
    pub fn new(
        probe: Arc<dyn ImapProbe>,
        secrets: Arc<dyn SecretStore>,
        accounts: AccountRepo,
        mailboxes: MailboxRepo,
    ) -> Self {
        Self {
            probe,
            secrets,
            accounts,
            mailboxes,
        }
    }

    fn validated(&self, input: &AccountAddInput) -> CoreResult<(ImapEndpoint, ImapCredentials)> {
        let email = input.email.trim();
        if !valid_email(email) {
            return Err(CoreError::Invalid("некорректный адрес почты".into()));
        }
        let host = input.imap_host.trim();
        if !valid_host(host) {
            return Err(CoreError::Invalid("некорректное имя IMAP-сервера".into()));
        }
        let security = ImapSecurity::parse(input.imap_security.trim())
            .ok_or_else(|| CoreError::Invalid("неизвестный режим защищённого соединения".into()))?;
        let username = input.username.trim();
        if username.is_empty() || username.len() > 320 {
            return Err(CoreError::Invalid("некорректное имя пользователя".into()));
        }
        if input.password.is_empty() {
            return Err(CoreError::Invalid("пароль не задан".into()));
        }
        Ok((
            ImapEndpoint {
                host: host.to_string(),
                port: input.imap_port,
                security,
            },
            ImapCredentials {
                username: username.to_string(),
                password: input.password.clone(),
            },
        ))
    }

    /// Проверяет подключение и возвращает список папок, ничего не сохраняя.
    pub async fn verify(&self, input: &AccountAddInput) -> CoreResult<Vec<RemoteMailbox>> {
        let (endpoint, credentials) = self.validated(input)?;
        self.probe.probe(&endpoint, &credentials).await
    }

    /// Проверяет подключение, сохраняет секрет и аккаунт с папками.
    /// При любой ошибке после сохранения секрета он удаляется — частичных
    /// аккаунтов не остаётся.
    pub async fn add_account(&self, input: &AccountAddInput) -> CoreResult<AccountView> {
        let (endpoint, credentials) = self.validated(input)?;
        let remote = self.probe.probe(&endpoint, &credentials).await?;

        let email = input.email.trim().to_string();
        for existing in self.accounts.list().await? {
            if existing.email.eq_ignore_ascii_case(&email) {
                return Err(CoreError::Invalid(
                    "аккаунт с таким адресом уже добавлен".into(),
                ));
            }
        }

        let id = Uuid::now_v7().to_string();
        let secret_ref = format!("rustmail:{id}");
        self.secrets.set(&secret_ref, &input.password)?;

        let record = AccountRecord {
            id: id.clone(),
            email,
            display_name: {
                let name = input.display_name.trim();
                (!name.is_empty()).then(|| name.to_string())
            },
            kind: "imap".into(),
            auth_kind: AuthKind::Password,
            username: credentials.username.clone(),
            secret_ref,
            imap_host: Some(endpoint.host.clone()),
            imap_port: Some(i64::from(endpoint.port)),
            imap_security: Some(endpoint.security.as_str().into()),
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
            sync_interval_s: 900,
            is_enabled: true,
            created_at: now_ts(),
            updated_at: now_ts(),
            oauth_provider: None,
            oauth_subject: None,
            oauth_secret_ref: None,
            oauth_secret_version: None,
            oauth_status: crate::domain::account::OAuthStatus::Active,
        };

        if let Err(err) = self.persist(&record, &remote).await {
            let _ = self.secrets.delete(&record.secret_ref);
            return Err(err);
        }

        self.account_view(&record).await
    }

    async fn persist(&self, record: &AccountRecord, remote: &[RemoteMailbox]) -> CoreResult<()> {
        self.accounts.create(record).await?;
        for mailbox in remote {
            let new = NewMailbox {
                account_id: record.id.clone(),
                remote_key: mailbox.remote_key.clone(),
                name: mailbox.name.clone(),
                role: mailbox.role.as_str().to_string(),
                delimiter: mailbox.delimiter.clone(),
                uid_validity: None,
                uid_next: None,
                last_uid: None,
                modseq: None,
                flags_synced_modseq: None,
                last_sync_at: None,
                total_count: 0,
                unread_count: 0,
            };
            if let Err(err) = self.mailboxes.create(&new).await {
                // Компенсация: не оставляем аккаунт без полного списка папок.
                let _ = self.accounts.delete(&record.id).await;
                return Err(err);
            }
        }
        Ok(())
    }

    pub async fn list_accounts(&self) -> CoreResult<Vec<AccountView>> {
        let mut views = Vec::new();
        for record in self.accounts.list().await? {
            views.push(self.account_view(&record).await?);
        }
        Ok(views)
    }

    /// Повторно проверяет аккаунт и обновляет список папок без дубликатов.
    pub async fn refresh_mailboxes(&self, id: &str) -> CoreResult<AccountView> {
        let record = self
            .accounts
            .get(id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        let secret_ref = record.password_secret_ref()?;
        let host = record
            .imap_host
            .clone()
            .ok_or_else(|| CoreError::Invalid("у аккаунта не задан IMAP-сервер".into()))?;
        let port = record
            .imap_port
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| CoreError::Invalid("у аккаунта не задан порт IMAP".into()))?;
        let security = record
            .imap_security
            .as_deref()
            .and_then(ImapSecurity::parse)
            .ok_or_else(|| CoreError::Invalid("неизвестный режим соединения".into()))?;
        let password = self
            .secrets
            .get(secret_ref)?
            .ok_or_else(|| CoreError::Secret("секрет аккаунта не найден".into()))?;
        let remote = self
            .probe
            .probe(
                &ImapEndpoint {
                    host,
                    port,
                    security,
                },
                &ImapCredentials {
                    username: record.username.clone(),
                    password,
                },
            )
            .await?;
        for mailbox in remote {
            let new = NewMailbox {
                account_id: record.id.clone(),
                remote_key: mailbox.remote_key,
                name: mailbox.name,
                role: mailbox.role.as_str().to_string(),
                delimiter: mailbox.delimiter,
                uid_validity: None,
                uid_next: None,
                last_uid: None,
                modseq: None,
                flags_synced_modseq: None,
                last_sync_at: None,
                total_count: 0,
                unread_count: 0,
            };
            self.mailboxes.upsert(&new).await?;
        }
        self.account_view(&record).await
    }

    /// Удаляет аккаунт вместе с папками и письмами (каскад в схеме БД)
    /// и затем удаляет секрет из хранилища.
    pub async fn delete_account(&self, id: &str) -> CoreResult<()> {
        let record = self
            .accounts
            .get(id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        // Секрет удаляется только для известного типа (OAuth) и только если
        // ссылка принадлежит этому аккаунту; парольные ссылки OAuth не трогает.
        crate::services::oauth::token_manager::deletable_oauth_secret(&record)?;
        match record.auth_kind {
            AuthKind::Oauth2 => {
                // Строка аккаунта и ссылка на удаляемый секрет фиксируются в
                // одной транзакции: сбой SecretStore не теряет информацию о
                // ключе, очередь будет повторена позже.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let Some(secret_ref) = self.accounts.delete_with_secret_tombstone(id, now).await?
                else {
                    return Ok(());
                };
                self.delete_pending_secret(&secret_ref).await;
            }
            AuthKind::Password => {
                // Парольный путь не меняется: прежний порядок и ошибки.
                if self.accounts.delete(id).await? {
                    self.secrets.delete(&record.secret_ref)?;
                    if let Some(smtp_ref) = record.smtp_secret_ref.as_deref() {
                        self.secrets.delete(smtp_ref)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Повторяет отложенное удаление OAuth-секретов из очереди
    /// `oauth_secret_deletions`. Возвращает число успешно удалённых.
    pub async fn retry_pending_secret_deletions(&self) -> CoreResult<usize> {
        let pending = self.accounts.pending_secret_deletions().await?;
        let mut removed = 0;
        for (secret_ref, account_id) in pending {
            // Удаляется только ключ OAuth-секрета этого же аккаунта: чужая
            // или неизвестная запись очереди не должна стирать пароль/секрет
            // другого аккаунта.
            if !crate::domain::account::is_owned_oauth_secret_key(&account_id, &secret_ref) {
                tracing::warn!("пропущена некорректная запись очереди удаления OAuth-секрета");
                continue;
            }
            if self.delete_pending_secret(&secret_ref).await {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Пытается удалить секрет из очереди. При успехе убирает запись из
    /// очереди; при сбое оставляет её для повторной попытки и не скрывает
    /// ошибку от остальных операций (в лог уходит только категория ошибки,
    /// не секрет).
    async fn delete_pending_secret(&self, secret_ref: &str) -> bool {
        match self.secrets.delete(secret_ref) {
            Ok(()) => {
                if let Err(err) = self.accounts.remove_secret_deletion(secret_ref).await {
                    tracing::warn!(error = %err, "не удалось обновить очередь удаления OAuth-секрета");
                }
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "не удалось удалить OAuth-секрет; повтор позже");
                false
            }
        }
    }

    /// Сохраняет отдельную SMTP-конфигурацию аккаунта. Пароль пишется только
    /// в SecretStore; пустой пароль сохраняет ранее записанный секрет.
    pub async fn set_smtp_settings(
        &self,
        account_id: &str,
        input: &SmtpSettingsInput,
    ) -> CoreResult<AccountView> {
        let mut record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        record.require_password_auth()?;
        let host = input.host.trim().to_string();
        if !valid_host(&host) {
            return Err(CoreError::Invalid("некорректное имя SMTP-сервера".into()));
        }
        if input.port == 0 {
            return Err(CoreError::Invalid("некорректный порт SMTP".into()));
        }
        let security = input.security.trim().to_ascii_lowercase();
        if security != "tls" && security != "starttls" {
            return Err(CoreError::Invalid(
                "неизвестный режим защищённого соединения".into(),
            ));
        }
        let username = input.username.trim().to_string();
        if username.is_empty() || username.len() > 320 || username.chars().any(char::is_control) {
            return Err(CoreError::Invalid(
                "некорректное имя пользователя SMTP".into(),
            ));
        }
        let secret_ref = smtp_secret_ref(account_id);
        let has_saved_secret = self.secrets.get(&secret_ref)?.is_some();
        if !input.password.is_empty() {
            self.secrets.set(&secret_ref, &input.password)?;
        } else if !has_saved_secret {
            return Err(CoreError::Invalid(
                "не задан пароль SMTP для нового подключения".into(),
            ));
        }
        record.smtp_host = Some(host);
        record.smtp_port = Some(i64::from(input.port));
        record.smtp_security = Some(security);
        record.smtp_username = Some(username);
        record.smtp_secret_ref = Some(secret_ref);
        record.smtp_auth = Some("password".into());
        record.updated_at = now_ts();
        self.accounts.update(&record).await?;
        self.account_view(&record).await
    }

    async fn account_view(&self, record: &AccountRecord) -> CoreResult<AccountView> {
        let security = record
            .imap_security
            .as_deref()
            .and_then(ImapSecurity::parse)
            .unwrap_or(ImapSecurity::Tls);
        let records = self.mailboxes.list_by_account(&record.id).await?;
        let roles: Vec<MailboxRole> = records
            .iter()
            .map(|mailbox| MailboxRole::parse(&mailbox.role).unwrap_or(MailboxRole::Custom))
            .collect();
        let items: Vec<(MailboxRole, &str, Option<&str>)> = records
            .iter()
            .zip(roles.iter())
            .map(|(mailbox, role)| (*role, mailbox.name.as_str(), mailbox.delimiter.as_deref()))
            .collect();
        // Старые записи без `\Archive` из БД получают эффективную роль архива без
        // миграции; при следующем обновлении списка папок роль сохранится.
        let archive_index = resolve_archive_index(&items);
        let drafts_index = resolve_drafts_index(&items);
        let mut mailboxes = Vec::new();
        for (index, mailbox) in records.into_iter().enumerate() {
            let mut role = roles[index];
            if Some(index) == archive_index {
                role = MailboxRole::Archive;
            } else if Some(index) == drafts_index {
                role = MailboxRole::Drafts;
            }
            mailboxes.push(MailboxView {
                id: mailbox.id,
                remote_key: mailbox.remote_key,
                name: mailbox.name,
                role,
                delimiter: mailbox.delimiter,
                total_count: mailbox.total_count,
                unread_count: mailbox.unread_count,
            });
        }
        Ok(AccountView {
            id: record.id.clone(),
            backend: crate::services::sync_backend::backend_for(record)
                .map(|backend| backend.as_str().to_string())
                .unwrap_or_else(|_| "unsupported".into()),
            gmail_permission: if record.kind == "gmail"
                && record.oauth_status == crate::domain::account::OAuthStatus::Active
            {
                self.accounts.gmail_permission(&record.id).await?
            } else {
                crate::domain::account::GmailPermission::Unknown
            },
            email: record.email.clone(),
            display_name: record.display_name.clone(),
            username: record.username.clone(),
            auth_kind: record.auth_kind,
            imap_host: record.imap_host.clone().unwrap_or_default(),
            imap_port: record.imap_port.map(|p| p as u16).unwrap_or(993),
            imap_security: security,
            smtp: match (
                record.smtp_host.as_deref(),
                record.smtp_security.as_deref(),
                record.smtp_username.as_deref(),
            ) {
                (Some(host), Some(sec), Some(username)) => Some(SmtpSettingsView {
                    host: host.to_string(),
                    port: record.smtp_port.map(|p| p as u16).unwrap_or(465),
                    security: sec.to_string(),
                    username: username.to_string(),
                    auth_kind: record
                        .smtp_auth
                        .clone()
                        .unwrap_or_else(|| "password".into()),
                    has_password: record.auth_kind == AuthKind::Password
                        && record
                            .smtp_secret_ref
                            .as_deref()
                            .map(|r| self.secrets.get(r).ok().flatten().is_some())
                            .unwrap_or(false),
                }),
                _ => None,
            },
            is_enabled: record.is_enabled,
            mailboxes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hosts_and_emails() {
        assert!(valid_host("imap.example.com"));
        assert!(valid_host("почта.пример.рф"));
        assert!(!valid_host(""));
        assert!(!valid_host("-bad.example.com"));
        assert!(!valid_host("bad-.example.com"));
        assert!(!valid_host("bad host"));
        assert!(!valid_host("user@host"));
        assert!(!valid_host("a..b"));
        assert!(!valid_host(&"x".repeat(64)));

        assert!(valid_email("user@example.com"));
        assert!(valid_email("ivan.petrov@mail.example.org"));
        assert!(!valid_email("no-at-sign"));
        assert!(!valid_email("a@"));
        assert!(!valid_email("@example.com"));
        assert!(!valid_email("bad email@example.com"));
        assert!(!valid_email("user@example.com\r\nBCC: x"));
    }

    #[test]
    fn debug_and_view_never_contain_password() {
        let input = AccountAddInput {
            display_name: "Личная".into(),
            email: "user@example.com".into(),
            imap_host: "imap.example.com".into(),
            imap_port: 993,
            imap_security: "tls".into(),
            username: "user".into(),
            password: "super-secret-password".into(),
        };
        assert!(!format!("{input:?}").contains("super-secret-password"));
        let view = AccountView {
            id: "id".into(),
            backend: "imap".into(),
            gmail_permission: crate::domain::account::GmailPermission::Unknown,
            email: "user@example.com".into(),
            display_name: None,
            username: "user".into(),
            auth_kind: AuthKind::Password,
            imap_host: "imap.example.com".into(),
            imap_port: 993,
            imap_security: ImapSecurity::Tls,
            smtp: None,
            is_enabled: true,
            mailboxes: Vec::new(),
        };
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("super-secret-password"));
        assert!(!json.contains("secret_ref"));
        assert!(json.contains("\"authKind\":\"password\""));
    }
}
