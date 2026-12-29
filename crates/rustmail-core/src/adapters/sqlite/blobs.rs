//! Репозиторий метаданных блобов и учёт ссылок для GC.

use sqlx::{FromRow, SqlitePool};

use crate::adapters::files::BlobStore;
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

    /// Регистрирует блоб (файл уже на диске и проверен вызывающим) или снимает
    /// с него пометку сироты. Не допускает регистрацию во время удаления.
    pub async fn upsert(&self, sha256: &str, size: i64, now: i64) -> CoreResult<BlobRecord> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|err| map_db_error("транзакция регистрации блоба", err))?;
        Self::upsert_in_tx(&mut tx, sha256, size, now).await?;
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация регистрации блоба", err))?;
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

    /// Шаг 1 GC: помечает сиротами блобы без ссылок из всех таблиц-владельцев.
    pub async fn mark_orphans(&self, now: i64) -> CoreResult<u64> {
        let result = sqlx::query(
            "UPDATE blobs SET orphan_since = ?1 \
             WHERE orphan_since IS NULL \
               AND NOT EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM imap_stage_blobs s WHERE s.sha256 = blobs.sha256)",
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
               AND NOT EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = blobs.sha256) \
               AND NOT EXISTS (SELECT 1 FROM imap_stage_blobs s WHERE s.sha256 = blobs.sha256) \
             ORDER BY sha256",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("список истёкших сирот", err))
    }

    /// Проверяет наличие файла в BlobStore и в той же транзакции регистрирует
    /// блоб, снимая возможное намерение его удалить. Первый оператор — запись
    /// (`DELETE`), поэтому проверка файла сериализована с переносом в карантин.
    pub async fn register_published(
        &self,
        store: &BlobStore,
        sha256: &str,
        size: i64,
        now: i64,
    ) -> CoreResult<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция публикации блоба", err))?;

        // Захватываем блокировку записи SQLite до проверки файла: GC не сможет
        // одновременно переместить файл в карантин.
        sqlx::query("DELETE FROM blob_deletions WHERE sha256 = ?1")
            .bind(sha256)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("отмена удаления блоба", err))?;

        let available = store
            .file_size(sha256)
            .map_err(|err| {
                let _ = err;
                CoreError::BlobUnavailable(sha256.to_string())
            })
            .ok()
            .flatten()
            == Some(size.max(0) as u64);
        if !available {
            tx.rollback()
                .await
                .map_err(|err| map_db_error("откат публикации блоба", err))?;
            return Err(CoreError::BlobUnavailable(format!(
                "файл блоба отсутствует или изменился: {sha256}"
            )));
        }

        Self::upsert_row_in_tx(&mut tx, sha256, size, now).await?;
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация публикации блоба", err))
    }

    /// Пишет данные в BlobStore и публикует блоб с повтором, если GC успел
    /// переместить старый файл до регистрации.
    pub async fn put_and_register(
        pool: &SqlitePool,
        store: &BlobStore,
        data: &[u8],
        now: i64,
    ) -> CoreResult<crate::adapters::files::BlobRef> {
        let repo = Self::new(pool.clone());
        let mut last_error = None;
        for _ in 0..3 {
            let blob = store.put(data)?;
            match repo
                .register_published(store, &blob.sha256, blob.size as i64, now)
                .await
            {
                Ok(()) => return Ok(blob),
                Err(CoreError::BlobUnavailable(reason)) => last_error = Some(reason),
                Err(err) => return Err(err),
            }
        }
        Err(CoreError::BlobUnavailable(last_error.unwrap_or_default()))
    }

    /// Снимает пометку сироты и обновляет время проверки в заданной транзакции.
    /// Пока блоб в очереди удаления, новая ссылка запрещена.
    pub async fn upsert_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        sha256: &str,
        size: i64,
        now: i64,
    ) -> CoreResult<()> {
        let deleting: i64 =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM blob_deletions WHERE sha256 = ?1)")
                .bind(sha256)
                .fetch_one(&mut **tx)
                .await
                .map_err(|err| map_db_error("проверка очереди удаления блоба", err))?;
        if deleting != 0 {
            return Err(CoreError::BlobUnavailable(format!(
                "блоб находится в процессе удаления: {sha256}"
            )));
        }
        Self::upsert_row_in_tx(tx, sha256, size, now).await
    }

    async fn upsert_row_in_tx(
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
