//! Репозиторий аккаунтов и их состояния синхронизации (курсор Gmail — на аккаунт).

use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::adapters::sqlite::map_db_error;
use crate::domain::account::{
    is_owned_oauth_secret_ref, AuthKind, GmailPermission, OAuthProvider, OAuthStatus,
};
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: String,
    pub email: String,
    pub display_name: Option<String>,
    pub kind: String,
    pub auth_kind: AuthKind,
    pub username: String,
    pub secret_ref: String,
    pub imap_host: Option<String>,
    pub imap_port: Option<i64>,
    pub imap_security: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i64>,
    pub smtp_security: Option<String>,
    pub smtp_username: Option<String>,
    pub smtp_secret_ref: Option<String>,
    pub smtp_auth: Option<String>,
    pub gmail_history_id: Option<String>,
    pub gmail_history_synced_at: Option<i64>,
    pub gmail_full_sync_at: Option<i64>,
    pub server_saves_sent: Option<i64>,
    pub sync_interval_s: i64,
    pub is_enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub oauth_provider: Option<OAuthProvider>,
    pub oauth_subject: Option<String>,
    pub oauth_secret_ref: Option<String>,
    pub oauth_secret_version: Option<i64>,
    pub oauth_status: OAuthStatus,
}

/// Строка таблицы `accounts` с сырым `auth_kind`: разбор идёт отдельно,
/// чтобы неизвестное значение давало понятную ошибку, а не тихий `password`.
#[derive(FromRow)]
struct AccountRow {
    id: String,
    email: String,
    display_name: Option<String>,
    kind: String,
    auth_kind: String,
    username: String,
    secret_ref: String,
    imap_host: Option<String>,
    imap_port: Option<i64>,
    imap_security: Option<String>,
    smtp_host: Option<String>,
    smtp_port: Option<i64>,
    smtp_security: Option<String>,
    smtp_username: Option<String>,
    smtp_secret_ref: Option<String>,
    smtp_auth: Option<String>,
    gmail_history_id: Option<String>,
    gmail_history_synced_at: Option<i64>,
    gmail_full_sync_at: Option<i64>,
    server_saves_sent: Option<i64>,
    sync_interval_s: i64,
    is_enabled: bool,
    created_at: i64,
    updated_at: i64,
    oauth_provider: Option<String>,
    oauth_subject: Option<String>,
    oauth_secret_ref: Option<String>,
    oauth_secret_version: Option<i64>,
    oauth_status: String,
}

impl AccountRow {
    fn into_record(self) -> CoreResult<AccountRecord> {
        let auth_kind = AuthKind::parse(&self.auth_kind).ok_or_else(|| {
            CoreError::Integrity(format!(
                "неизвестное значение auth_kind у аккаунта {}: {:?}",
                self.id, self.auth_kind
            ))
        })?;
        let oauth_provider = self
            .oauth_provider
            .as_deref()
            .map(|value| {
                OAuthProvider::parse(value).ok_or_else(|| {
                    CoreError::Integrity(format!(
                        "неизвестное значение oauth_provider у аккаунта {}: {:?}",
                        self.id, value
                    ))
                })
            })
            .transpose()?;
        let oauth_status = OAuthStatus::parse(&self.oauth_status).ok_or_else(|| {
            CoreError::Integrity(format!(
                "неизвестное значение oauth_status у аккаунта {}: {:?}",
                self.id, self.oauth_status
            ))
        })?;
        let record = AccountRecord {
            id: self.id,
            email: self.email,
            display_name: self.display_name,
            kind: self.kind,
            auth_kind,
            username: self.username,
            secret_ref: self.secret_ref,
            imap_host: self.imap_host,
            imap_port: self.imap_port,
            imap_security: self.imap_security,
            smtp_host: self.smtp_host,
            smtp_port: self.smtp_port,
            smtp_security: self.smtp_security,
            smtp_username: self.smtp_username,
            smtp_secret_ref: self.smtp_secret_ref,
            smtp_auth: self.smtp_auth,
            gmail_history_id: self.gmail_history_id,
            gmail_history_synced_at: self.gmail_history_synced_at,
            gmail_full_sync_at: self.gmail_full_sync_at,
            server_saves_sent: self.server_saves_sent,
            sync_interval_s: self.sync_interval_s,
            is_enabled: self.is_enabled,
            created_at: self.created_at,
            updated_at: self.updated_at,
            oauth_provider,
            oauth_subject: self.oauth_subject,
            oauth_secret_ref: self.oauth_secret_ref,
            oauth_secret_version: self.oauth_secret_version,
            oauth_status,
        };
        record.validate_oauth_integrity()?;
        Ok(record)
    }
}

impl AccountRecord {
    /// Ключ пароля IMAP в SecretStore. OAuth 2.0 хранит секреты иначе, поэтому
    /// парольный сценарий не должен читать `secret_ref` такого аккаунта.
    pub fn password_secret_ref(&self) -> CoreResult<&str> {
        match self.auth_kind {
            AuthKind::Password => Ok(self.secret_ref.as_str()),
            AuthKind::Oauth2 => Err(CoreError::Unsupported(
                "парольный сценарий недоступен для аккаунта с auth_kind=oauth2",
            )),
        }
    }

    /// Проверка перед любым использованием парольных учётных данных (IMAP/SMTP).
    pub fn require_password_auth(&self) -> CoreResult<()> {
        match self.auth_kind {
            AuthKind::Password => Ok(()),
            AuthKind::Oauth2 => Err(CoreError::Unsupported(
                "парольный сценарий недоступен для аккаунта с auth_kind=oauth2",
            )),
        }
    }

    /// Ссылка на refresh token в SecretStore. Парольные аккаунты OAuth-секрет
    /// не имеют и не читают его.
    pub fn oauth_secret_ref(&self) -> CoreResult<(&str, i64)> {
        match self.auth_kind {
            AuthKind::Password => Err(CoreError::Unsupported(
                "OAuth-секрет недоступен для аккаунта с auth_kind=password",
            )),
            AuthKind::Oauth2 => {
                let secret_ref = self.oauth_secret_ref.as_deref().ok_or_else(|| {
                    CoreError::Integrity("OAuth-аккаунт без oauth_secret_ref".into())
                })?;
                let version = self.oauth_secret_version.ok_or_else(|| {
                    CoreError::Integrity("OAuth-аккаунт без oauth_secret_version".into())
                })?;
                if version < 1 {
                    return Err(CoreError::Integrity(
                        "oauth_secret_version должен быть >= 1".into(),
                    ));
                }
                Ok((secret_ref, version))
            }
        }
    }

    /// Согласованность OAuth-полей (межполевые CHECK в SQLite недоступны после ALTER TABLE).
    fn validate_oauth_integrity(&self) -> CoreResult<()> {
        match self.auth_kind {
            AuthKind::Password => {
                if self.oauth_provider.is_some()
                    || self.oauth_subject.is_some()
                    || self.oauth_secret_ref.is_some()
                    || self.oauth_secret_version.is_some()
                {
                    return Err(CoreError::Integrity(
                        "OAuth-поля заполнены у аккаунта с auth_kind=password".into(),
                    ));
                }
            }
            AuthKind::Oauth2 => {
                if self.oauth_provider.is_none()
                    || self.oauth_subject.is_none()
                    || self.oauth_secret_ref.is_none()
                    || self.oauth_secret_version.is_none()
                {
                    return Err(CoreError::Integrity(
                        "OAuth-аккаунт без обязательных oauth_* полей".into(),
                    ));
                }
                if self.oauth_secret_version.is_some_and(|version| version < 1) {
                    return Err(CoreError::Integrity(
                        "oauth_secret_version должен быть >= 1".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    pub account_id: String,
    pub gmail_history_id: Option<String>,
    pub gmail_history_synced_at: Option<i64>,
    pub gmail_full_sync_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct AccountRepo {
    pool: SqlitePool,
}

const ACCOUNT_COLUMNS: &str = "id, email, display_name, kind, auth_kind, username, secret_ref, \
    imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security, \
    smtp_username, smtp_secret_ref, smtp_auth, \
    gmail_history_id, gmail_history_synced_at, gmail_full_sync_at, \
    server_saves_sent, sync_interval_s, is_enabled, created_at, updated_at, \
    oauth_provider, oauth_subject, oauth_secret_ref, oauth_secret_version, oauth_status";

impl AccountRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, account: &AccountRecord) -> CoreResult<AccountRecord> {
        account.validate_oauth_integrity()?;
        let sql = format!(
            "INSERT INTO accounts ({ACCOUNT_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29)"
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&account.id)
            .bind(&account.email)
            .bind(&account.display_name)
            .bind(&account.kind)
            .bind(account.auth_kind.as_str())
            .bind(&account.username)
            .bind(&account.secret_ref)
            .bind(&account.imap_host)
            .bind(account.imap_port)
            .bind(&account.imap_security)
            .bind(&account.smtp_host)
            .bind(account.smtp_port)
            .bind(&account.smtp_security)
            .bind(&account.smtp_username)
            .bind(&account.smtp_secret_ref)
            .bind(&account.smtp_auth)
            .bind(&account.gmail_history_id)
            .bind(account.gmail_history_synced_at)
            .bind(account.gmail_full_sync_at)
            .bind(account.server_saves_sent)
            .bind(account.sync_interval_s)
            .bind(account.is_enabled)
            .bind(account.created_at)
            .bind(account.updated_at)
            .bind(account.oauth_provider.map(OAuthProvider::as_str))
            .bind(&account.oauth_subject)
            .bind(&account.oauth_secret_ref)
            .bind(account.oauth_secret_version)
            .bind(account.oauth_status.as_str())
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("создание аккаунта", err))?;
        self.get(&account.id).await?.ok_or_else(|| {
            crate::error::CoreError::Integrity("аккаунт не найден после вставки".into())
        })
    }

    pub async fn get(&self, id: &str) -> CoreResult<Option<AccountRecord>> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1");
        let row = sqlx::query_as::<_, AccountRow>(AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("чтение аккаунта", err))?;
        row.map(AccountRow::into_record).transpose()
    }

    pub async fn list(&self) -> CoreResult<Vec<AccountRecord>> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY created_at, id");
        let rows = sqlx::query_as::<_, AccountRow>(AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список аккаунтов", err))?;
        rows.into_iter().map(AccountRow::into_record).collect()
    }

    /// Обновляет редактируемые поля аккаунта (курсоры синхронизации меняются отдельно).
    pub async fn update(&self, account: &AccountRecord) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE accounts SET email = ?2, display_name = ?3, kind = ?4, auth_kind = ?5, \
             username = ?6, secret_ref = ?7, imap_host = ?8, imap_port = ?9, imap_security = ?10, \
             smtp_host = ?11, smtp_port = ?12, smtp_security = ?13, server_saves_sent = ?14, \
             sync_interval_s = ?15, is_enabled = ?16, updated_at = ?17, \
             smtp_username = ?18, smtp_secret_ref = ?19, smtp_auth = ?20 WHERE id = ?1",
        )
        .bind(&account.id)
        .bind(&account.email)
        .bind(&account.display_name)
        .bind(&account.kind)
        .bind(account.auth_kind.as_str())
        .bind(&account.username)
        .bind(&account.secret_ref)
        .bind(&account.imap_host)
        .bind(account.imap_port)
        .bind(&account.imap_security)
        .bind(&account.smtp_host)
        .bind(account.smtp_port)
        .bind(&account.smtp_security)
        .bind(account.server_saves_sent)
        .bind(account.sync_interval_s)
        .bind(account.is_enabled)
        .bind(account.updated_at)
        .bind(&account.smtp_username)
        .bind(&account.smtp_secret_ref)
        .bind(&account.smtp_auth)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление аккаунта", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn delete(&self, id: &str) -> CoreResult<bool> {
        let result = sqlx::query("DELETE FROM accounts WHERE id = ?1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("удаление аккаунта", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn get_sync_state(&self, account_id: &str) -> CoreResult<Option<SyncState>> {
        type SyncRow = (String, Option<String>, Option<i64>, Option<i64>);
        let row: Option<SyncRow> = sqlx::query_as(
            "SELECT id, gmail_history_id, gmail_history_synced_at, gmail_full_sync_at \
             FROM accounts WHERE id = ?1",
        )
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение состояния синхронизации", err))?;
        Ok(row.map(
            |(account_id, gmail_history_id, gmail_history_synced_at, gmail_full_sync_at)| {
                SyncState {
                    account_id,
                    gmail_history_id,
                    gmail_history_synced_at,
                    gmail_full_sync_at,
                }
            },
        ))
    }

    pub async fn update_sync_state(&self, state: &SyncState) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE accounts SET gmail_history_id = ?2, gmail_history_synced_at = ?3, \
             gmail_full_sync_at = ?4 WHERE id = ?1",
        )
        .bind(&state.account_id)
        .bind(&state.gmail_history_id)
        .bind(state.gmail_history_synced_at)
        .bind(state.gmail_full_sync_at)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление состояния синхронизации", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Атомарная смена ссылки на refresh token при ротации: обновляет строку,
    /// только если аккаунт — OAuth2, текущая ссылка равна `expected_secret_ref`,
    /// а версия равна `expected_version` (оптимистичная блокировка CAS).
    /// Возвращает `false`, если строка уже изменена или удалена.
    pub async fn switch_oauth_secret(
        &self,
        account_id: &str,
        expected_secret_ref: &str,
        expected_version: i64,
        new_secret_ref: &str,
        new_version: i64,
    ) -> CoreResult<bool> {
        if new_version != expected_version + 1 {
            return Err(CoreError::Integrity(
                "версия OAuth-секрета должна увеличиваться на 1".into(),
            ));
        }
        let result = sqlx::query(
            "UPDATE accounts SET oauth_secret_ref = ?2, oauth_secret_version = ?3, \
             updated_at = CAST(strftime('%s','now') AS INTEGER) \
             WHERE id = ?1 AND auth_kind = 'oauth2' \
             AND oauth_secret_ref = ?4 AND oauth_secret_version = ?5",
        )
        .bind(account_id)
        .bind(new_secret_ref)
        .bind(new_version)
        .bind(expected_secret_ref)
        .bind(expected_version)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("смена ссылки OAuth-секрета", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Ищет аккаунт по email (email уникален в схеме).
    pub async fn find_by_email(&self, email: &str) -> CoreResult<Option<AccountRecord>> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE email = ?1");
        let row: Option<AccountRow> = sqlx::query_as(AssertSqlSafe(sql.as_str()))
            .bind(email)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск аккаунта по email", err))?;
        row.map(AccountRow::into_record).transpose()
    }

    /// Обновляет отображаемый email OAuth-аккаунта (например, после смены
    /// адреса у провайдера). `oauth_subject` при этом не меняется.
    pub async fn update_oauth_email(&self, account_id: &str, email: &str) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE accounts SET email = ?2, username = ?2, \
             updated_at = CAST(strftime('%s','now') AS INTEGER) \
             WHERE id = ?1 AND auth_kind = 'oauth2'",
        )
        .bind(account_id)
        .bind(email)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление email OAuth-аккаунта", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Атомарно удаляет OAuth-аккаунт и фиксирует в очереди
    /// `oauth_secret_deletions` ту ссылку на секрет, которая актуальна в момент
    /// удаления строки (а не прочитанную ранее): так ротация refresh token,
    /// успевшая закоммититься до удаления, не оставляет секрет-сироту.
    /// Возвращает ссылку на секрет для удаления из SecretStore или `None`,
    /// если строка не найдена. Некорректная/чужая ссылка откатывает удаление.
    pub async fn delete_with_secret_tombstone(
        &self,
        account_id: &str,
        now: i64,
    ) -> CoreResult<Option<String>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("удаление OAuth-аккаунта", err))?;
        let row: Option<(String, Option<String>, Option<i64>)> = sqlx::query_as(
            "DELETE FROM accounts WHERE id = ?1 \
             RETURNING auth_kind, oauth_secret_ref, oauth_secret_version",
        )
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| map_db_error("удаление аккаунта", err))?;
        let Some((auth_kind, secret_ref, version)) = row else {
            tx.rollback()
                .await
                .map_err(|err| map_db_error("удаление аккаунта", err))?;
            return Ok(None);
        };
        let secret_ref = match (auth_kind.as_str(), secret_ref, version) {
            ("oauth2", Some(secret_ref), Some(version))
                if is_owned_oauth_secret_ref(account_id, &secret_ref, version) =>
            {
                secret_ref
            }
            ("oauth2", _, _) => {
                tx.rollback()
                    .await
                    .map_err(|err| map_db_error("удаление аккаунта", err))?;
                return Err(CoreError::Integrity(
                    "OAuth-аккаунт без корректной ссылки на секрет".into(),
                ));
            }
            _ => {
                tx.rollback()
                    .await
                    .map_err(|err| map_db_error("удаление аккаунта", err))?;
                return Err(CoreError::Integrity(
                    "удаление OAuth-секрета допустимо только для OAuth-аккаунта".into(),
                ));
            }
        };
        sqlx::query(
            "INSERT OR REPLACE INTO oauth_secret_deletions (secret_ref, account_id, created_at) \
             VALUES (?1, ?2, ?3)",
        )
        .bind(&secret_ref)
        .bind(account_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("очередь удаления OAuth-секрета", err))?;
        tx.commit()
            .await
            .map_err(|err| map_db_error("удаление OAuth-аккаунта", err))?;
        Ok(Some(secret_ref))
    }

    /// Ставит ключ OAuth-секрета в очередь удаления (например, если
    /// немедленное удаление старого секрета после ротации не удалось).
    pub async fn enqueue_secret_deletion(
        &self,
        secret_ref: &str,
        account_id: &str,
        now: i64,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO oauth_secret_deletions (secret_ref, account_id, created_at) \
             VALUES (?1, ?2, ?3)",
        )
        .bind(secret_ref)
        .bind(account_id)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("очередь удаления OAuth-секрета", err))?;
        Ok(())
    }

    /// Пары `(secret_ref, account_id)`, ожидающие удаления из SecretStore.
    pub async fn pending_secret_deletions(&self) -> CoreResult<Vec<(String, String)>> {
        sqlx::query_as(
            "SELECT secret_ref, account_id FROM oauth_secret_deletions \
             ORDER BY created_at, secret_ref",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("очередь удаления OAuth-секрета", err))
    }

    /// Убирает ссылку из очереди после успешного удаления секрета.
    pub async fn remove_secret_deletion(&self, secret_ref: &str) -> CoreResult<bool> {
        let result = sqlx::query("DELETE FROM oauth_secret_deletions WHERE secret_ref = ?1")
            .bind(secret_ref)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("очередь удаления OAuth-секрета", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Переводит OAuth-аккаунт в статус `reauth_required`/`active`.
    pub async fn set_oauth_status(
        &self,
        account_id: &str,
        status: OAuthStatus,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE accounts SET oauth_status = ?2 WHERE id = ?1 AND auth_kind = 'oauth2'",
        )
        .bind(account_id)
        .bind(status.as_str())
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление статуса OAuth", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Поиск OAuth-аккаунта по (провайдер, subject) для повторного подключения.
    pub async fn find_by_oauth_identity(
        &self,
        provider: OAuthProvider,
        subject: &str,
    ) -> CoreResult<Option<AccountRecord>> {
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts \
             WHERE auth_kind = 'oauth2' AND oauth_provider = ?1 AND oauth_subject = ?2"
        );
        let row: Option<AccountRow> = sqlx::query_as(AssertSqlSafe(sql.as_str()))
            .bind(provider.as_str())
            .bind(subject)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск OAuth-аккаунта", err))?;
        row.map(AccountRow::into_record).transpose()
    }

    pub async fn gmail_permission(&self, account_id: &str) -> CoreResult<GmailPermission> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT permission FROM gmail_permissions WHERE account_id = ?1")
                .bind(account_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|err| map_db_error("чтение разрешения Gmail", err))?;
        value
            .as_deref()
            .and_then(GmailPermission::parse)
            .map_or_else(|| Ok(GmailPermission::Unknown), Ok)
    }

    pub async fn switch_oauth_secret_with_permission(
        &self,
        account_id: &str,
        old_ref: &str,
        old_version: i64,
        new_ref: &str,
        new_version: i64,
        permission: GmailPermission,
    ) -> CoreResult<bool> {
        if new_version != old_version + 1 {
            return Err(CoreError::Invalid(
                "некорректная смена разрешения Gmail".into(),
            ));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция OAuth", err))?;
        let result = sqlx::query(
            "UPDATE accounts SET oauth_secret_ref = ?2, oauth_secret_version = ?3, \
             updated_at = CAST(strftime('%s','now') AS INTEGER) \
             WHERE id = ?1 AND kind = 'gmail' AND auth_kind = 'oauth2' \
             AND oauth_provider = 'google' AND oauth_secret_ref = ?4 AND oauth_secret_version = ?5",
        )
        .bind(account_id)
        .bind(new_ref)
        .bind(new_version)
        .bind(old_ref)
        .bind(old_version)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("смена OAuth-секрета Gmail", err))?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        if permission == GmailPermission::Unknown {
            sqlx::query("DELETE FROM gmail_permissions WHERE account_id = ?1")
                .bind(account_id)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("сброс разрешения Gmail", err))?;
        } else {
            sqlx::query(
                "INSERT INTO gmail_permissions(account_id, permission, confirmed_at) \
                 VALUES (?1, ?2, CAST(strftime('%s','now') AS INTEGER)) \
                 ON CONFLICT(account_id) DO UPDATE SET permission = excluded.permission, confirmed_at = excluded.confirmed_at",
            )
            .bind(account_id)
            .bind(permission.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("сохранение разрешения Gmail", err))?;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация разрешения Gmail", err))?;
        Ok(true)
    }

    pub async fn set_gmail_permission(
        &self,
        account_id: &str,
        permission: GmailPermission,
    ) -> CoreResult<()> {
        if permission == GmailPermission::Unknown {
            return Err(CoreError::Invalid(
                "неизвестное разрешение нельзя подтвердить".into(),
            ));
        }
        let result = sqlx::query(
            "INSERT INTO gmail_permissions(account_id, permission, confirmed_at) \
             SELECT id, ?2, CAST(strftime('%s','now') AS INTEGER) FROM accounts \
             WHERE id = ?1 AND kind = 'gmail' AND auth_kind = 'oauth2' AND oauth_provider = 'google' \
             ON CONFLICT(account_id) DO UPDATE SET permission = excluded.permission, confirmed_at = excluded.confirmed_at",
        )
        .bind(account_id)
        .bind(permission.as_str())
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("сохранение разрешения Gmail", err))?;
        if result.rows_affected() == 0 {
            return Err(CoreError::NotFound("Gmail-аккаунт не найден".into()));
        }
        Ok(())
    }

    pub async fn clear_gmail_permission(&self, account_id: &str) -> CoreResult<()> {
        sqlx::query("DELETE FROM gmail_permissions WHERE account_id = ?1")
            .bind(account_id)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("сброс неподтверждённого разрешения Gmail", err))?;
        Ok(())
    }
}
