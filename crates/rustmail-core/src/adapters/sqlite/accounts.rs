//! Репозиторий аккаунтов и их состояния синхронизации (курсор Gmail — на аккаунт).

use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::adapters::sqlite::map_db_error;
use crate::error::CoreResult;

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct AccountRecord {
    pub id: String,
    pub email: String,
    pub display_name: Option<String>,
    pub kind: String,
    pub auth_kind: String,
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
    server_saves_sent, sync_interval_s, is_enabled, created_at, updated_at";

impl AccountRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, account: &AccountRecord) -> CoreResult<AccountRecord> {
        let sql = format!(
            "INSERT INTO accounts ({ACCOUNT_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)"
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&account.id)
            .bind(&account.email)
            .bind(&account.display_name)
            .bind(&account.kind)
            .bind(&account.auth_kind)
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
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("создание аккаунта", err))?;
        self.get(&account.id).await?.ok_or_else(|| {
            crate::error::CoreError::Integrity("аккаунт не найден после вставки".into())
        })
    }

    pub async fn get(&self, id: &str) -> CoreResult<Option<AccountRecord>> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1");
        sqlx::query_as::<_, AccountRecord>(AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("чтение аккаунта", err))
    }

    pub async fn list(&self) -> CoreResult<Vec<AccountRecord>> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY created_at, id");
        sqlx::query_as::<_, AccountRecord>(AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список аккаунтов", err))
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
        .bind(&account.auth_kind)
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
}
