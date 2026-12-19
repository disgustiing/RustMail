//! Репозиторий метаданных блобов и учёт ссылок для GC.

use sqlx::{FromRow, SqlitePool};

use crate::adapters::sqlite::map_db_error;
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct BlobRecord {
    pub sha256: String,
    pub size: i64,
    pub created_at: i64,
    pub verified_at: Option<i64>,
    pub state: String,
    pub orphan_since: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct BlobRepo {
    pool: SqlitePool,
}

impl BlobRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Регистрирует блоб (файл уже на диске) или снимает с него пометку сироты.
    pub async fn upsert(&self, sha256: &str, size: i64, now: i64) -> CoreResult<BlobRecord> {
        sqlx::query(
            "INSERT INTO blobs(sha256, size, created_at, verified_at, state, orphan_since) \
             VALUES (?1, ?2, ?3, ?3, 'ok', NULL) \
             ON CONFLICT(sha256) DO UPDATE SET size = excluded.size, \
             verified_at = excluded.verified_at, state = 'ok', orphan_since = NULL",
        )
        .bind(sha256)
        .bind(size)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("регистрация блоба", err))?;
        self.get(sha256)
            .await?
            .ok_or_else(|| CoreError::Integrity("блоб не найден после вставки".into()))
    }

    pub async fn get(&self, sha256: &str) -> CoreResult<Option<BlobRecord>> {
        sqlx::query_as::<_, BlobRecord>(
            "SELECT sha256, size, created_at, verified_at, state, orphan_since \
             FROM blobs WHERE sha256 = ?1",
        )
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение блоба", err))
    }

    pub async fn list_sha256(&self) -> CoreResult<Vec<String>> {
        sqlx::query_scalar("SELECT sha256 FROM blobs")
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список блобов", err))
    }

    pub async fn mark_verified(&self, sha256: &str, now: i64) -> CoreResult<bool> {
        let result =
            sqlx::query("UPDATE blobs SET verified_at = ?2, state = 'ok' WHERE sha256 = ?1")
                .bind(sha256)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(|err| map_db_error("отметка проверки блоба", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mark_damaged(&self, sha256: &str, now: i64) -> CoreResult<bool> {
        let result =
            sqlx::query("UPDATE blobs SET state = 'damaged', verified_at = ?2 WHERE sha256 = ?1")
                .bind(sha256)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(|err| map_db_error("отметка повреждения блоба", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Шаг 1 GC: помечает сиротами блобы без ссылок из messages и outbox.
    pub async fn mark_orphans(&self, now: i64) -> CoreResult<u64> {
        let result = sqlx::query(
            "UPDATE blobs SET orphan_since = ?1 \
             WHERE orphan_since IS NULL \
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = blobs.sha256)",
        )
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("пометка сирот", err))?;
        Ok(result.rows_affected())
    }

    pub async fn list_orphans_due(&self, cutoff: i64) -> CoreResult<Vec<BlobRecord>> {
        sqlx::query_as::<_, BlobRecord>(
            "SELECT sha256, size, created_at, verified_at, state, orphan_since \
             FROM blobs WHERE orphan_since IS NOT NULL AND orphan_since <= ?1 \
             ORDER BY sha256",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("список истёкших сирот", err))
    }

    /// Удаляет строку сироты, только если она всё ещё не имеет ссылок и окно истекло.
    ///
    /// `remove_file` вызывается внутри транзакции после удаления строки: если удалить
    /// файл не удалось, транзакция откатывается и строка остаётся для повторной попытки.
    pub async fn purge_orphan<F>(
        &self,
        sha256: &str,
        cutoff: i64,
        remove_file: F,
    ) -> CoreResult<bool>
    where
        F: FnOnce() -> CoreResult<()>,
    {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция очистки блоба", err))?;

        let result = sqlx::query(
            "DELETE FROM blobs WHERE sha256 = ?1 AND orphan_since IS NOT NULL \
               AND orphan_since <= ?2 \
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = blobs.sha256)",
        )
        .bind(sha256)
        .bind(cutoff)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("удаление строки сироты", err))?;

        if result.rows_affected() == 0 {
            tx.rollback()
                .await
                .map_err(|err| map_db_error("откат очистки блоба", err))?;
            return Ok(false);
        }

        if let Err(err) = remove_file() {
            tx.rollback()
                .await
                .map_err(|rollback_err| map_db_error("откат очистки блоба", rollback_err))?;
            return Err(err);
        }

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация очистки блоба", err))?;
        Ok(true)
    }

    /// Снимает пометку сироты и обновляет время проверки в заданной транзакции
    /// (используется репозиторием сообщений при привязке письма к блобу).
    pub async fn upsert_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        sha256: &str,
        size: i64,
        now: i64,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO blobs(sha256, size, created_at, verified_at, state, orphan_since) \
             VALUES (?1, ?2, ?3, ?3, 'ok', NULL) \
             ON CONFLICT(sha256) DO UPDATE SET size = excluded.size, \
             verified_at = excluded.verified_at, state = 'ok', orphan_since = NULL",
        )
        .bind(sha256)
        .bind(size)
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(|err| map_db_error("регистрация блоба в транзакции", err))?;
        Ok(())
    }
}
