//! Репозиторий локальных правил блокировки отправителей (этап 6.7).
//!
//! Блокировка — локальное правило: письма не удаляются и провайдеру ничего
//! не отправляется. Хранится только нормализованный адрес, домен целиком
//! никогда не блокируется.

use serde::Serialize;
use sqlx::SqlitePool;

use crate::adapters::newsletter::validate_email;
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockedSender {
    pub email: String,
    pub created_at: i64,
}

pub struct BlockedSenderRepo {
    pool: SqlitePool,
}

impl BlockedSenderRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Сохраняет нормализованный адрес. Ошибка валидации — `Invalid`.
    pub async fn block(&self, account_id: &str, email: &str, now: i64) -> CoreResult<()> {
        let normalized = validate_email(email)
            .ok_or_else(|| CoreError::Invalid("некорректный адрес отправителя".into()))?;
        sqlx::query(
            "INSERT INTO blocked_senders(account_id, email, created_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(account_id, email) DO NOTHING",
        )
        .bind(account_id)
        .bind(normalized)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|err| crate::adapters::sqlite::map_db_error("блокировка отправителя", err))?;
        Ok(())
    }

    pub async fn unblock(&self, account_id: &str, email: &str) -> CoreResult<bool> {
        let normalized = validate_email(email)
            .ok_or_else(|| CoreError::Invalid("некорректный адрес отправителя".into()))?;
        let result =
            sqlx::query("DELETE FROM blocked_senders WHERE account_id = ?1 AND email = ?2")
                .bind(account_id)
                .bind(normalized)
                .execute(&self.pool)
                .await
                .map_err(|err| {
                    crate::adapters::sqlite::map_db_error("разблокировка отправителя", err)
                })?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn is_blocked(&self, account_id: &str, email: &str) -> CoreResult<bool> {
        let normalized = validate_email(email)
            .ok_or_else(|| CoreError::Invalid("некорректный адрес отправителя".into()))?;
        let row: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM blocked_senders WHERE account_id = ?1 AND email = ?2",
        )
        .bind(account_id)
        .bind(normalized)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            crate::adapters::sqlite::map_db_error("проверка блокировки отправителя", err)
        })?;
        Ok(row.is_some())
    }

    pub async fn list(&self, account_id: &str) -> CoreResult<Vec<BlockedSender>> {
        sqlx::query_as::<_, BlockedSenderRow>(
            "SELECT email, created_at FROM blocked_senders \
             WHERE account_id = ?1 ORDER BY created_at DESC, email",
        )
        .bind(account_id)
        .fetch_all(&self.pool)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| BlockedSender {
                    email: row.email,
                    created_at: row.created_at,
                })
                .collect()
        })
        .map_err(|err| {
            crate::adapters::sqlite::map_db_error("список заблокированных отправителей", err)
        })
    }
}

#[derive(Debug, sqlx::FromRow)]
struct BlockedSenderRow {
    email: String,
    created_at: i64,
}
