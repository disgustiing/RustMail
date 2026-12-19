//! Garbage collection блобов и восстановление после сбоев.
//!
//! Порядок безопасен для данных:
//! - блоб с активной ссылкой (`messages.blob_sha256`, `outbox.raw_sha256` или
//!   `draft_attachments.blob_sha256`)
//!   не помечается сиротой и не удаляется (дополнительно страхует `ON DELETE RESTRICT`);
//! - удаление файла и строки `blobs` выполняются в одной транзакции: если файл
//!   удалить не удалось, транзакция откатывается;
//! - файлы без строки в `blobs` удаляются только после окна защиты;
//! - временные `.part`-файлы очищаются по отдельному, более короткому окну.

use std::collections::HashSet;

use sqlx::SqlitePool;

use crate::adapters::files::BlobStore;
use crate::adapters::sqlite::BlobRepo;
use crate::error::{CoreError, CoreResult};

/// Окно защиты сироты в `blobs` и «бесхозных» файлов — 24 часа (§10.5).
pub const ORPHAN_WINDOW_SECS: i64 = 24 * 60 * 60;
/// Временные файлы записи старше часа считаются брошенными.
pub const TEMP_FILE_MAX_AGE_SECS: i64 = 60 * 60;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_field_names)]
pub struct GcReport {
    pub marked_orphans: u64,
    pub removed_orphan_rows: u64,
    pub removed_orphan_files: u64,
    pub missing_orphan_files: u64,
    pub removed_unknown_files: u64,
    pub removed_temp_files: u64,
}

/// Полный цикл: очистка `.part`, пометка сирот, удаление истёкших сирот и
/// файлов без записи в БД. `now` — текущее время (epoch-секунды), в тестах
/// подставляется управляемое значение.
pub async fn collect_garbage(
    pool: &SqlitePool,
    store: &BlobStore,
    now: i64,
) -> CoreResult<GcReport> {
    let repo = BlobRepo::new(pool.clone());
    let mut report = GcReport {
        removed_temp_files: store.remove_stale_temp_files(now - TEMP_FILE_MAX_AGE_SECS)?,
        ..GcReport::default()
    };
    report.marked_orphans = repo.mark_orphans(now).await?;

    let cutoff = now - ORPHAN_WINDOW_SECS;
    let due = repo.list_orphans_due(cutoff).await?;
    for blob in due {
        let sha = blob.sha256.clone();
        let file_existed = store.exists(&sha)?;
        let removed_row = repo
            .purge_orphan(&sha, cutoff, || store.remove(&sha).map(|_| ()))
            .await?;
        if removed_row {
            report.removed_orphan_rows += 1;
            if file_existed {
                report.removed_orphan_files += 1;
            } else {
                report.missing_orphan_files += 1;
            }
        }
    }

    // Файлы, для которых нет строки в blobs (например, авария после rename,
    // но до фиксации метаданных). Храним те же 24 часа.
    let known: HashSet<String> = repo.list_sha256().await?.into_iter().collect();
    for file in store.list_blob_files()? {
        if known.contains(&file.sha256) {
            continue;
        }
        if file.modified_unix <= cutoff && store.remove(&file.sha256)? {
            report.removed_unknown_files += 1;
        }
    }

    Ok(report)
}

/// Восстановление при старте: безопасно повторяет GC. Повторный запуск
/// после аварийного завершения не повреждает хранилище.
pub async fn recover_storage(
    pool: &SqlitePool,
    store: &BlobStore,
    now: i64,
) -> CoreResult<GcReport> {
    collect_garbage(pool, store, now).await
}

/// Проверяет все блобы, на которые ссылаются письма: расхождение размера или
/// хэша помечает блоб как `damaged`.
pub async fn verify_referenced_blobs(
    pool: &SqlitePool,
    store: &BlobStore,
    now: i64,
) -> CoreResult<u64> {
    let repo = BlobRepo::new(pool.clone());
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT DISTINCT b.sha256, b.size FROM blobs b \
         WHERE EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = b.sha256) \
            OR EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = b.sha256) \
            OR EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = b.sha256) \
            OR EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = b.sha256)",
    )
    .fetch_all(pool)
    .await
    .map_err(CoreError::Database)?;

    let mut damaged = 0u64;
    for (sha, expected_size) in rows {
        let ok = match store.file_size(&sha) {
            Ok(Some(size)) if size as i64 == expected_size => store.verify(&sha).is_ok(),
            _ => false,
        };
        if ok {
            repo.mark_verified(&sha, now).await?;
        } else {
            repo.mark_damaged(&sha, now).await?;
            damaged += 1;
        }
    }
    Ok(damaged)
}
