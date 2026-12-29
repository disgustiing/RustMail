//! Garbage collection блобов и восстановление после сбоев.
//!
//! Удаление двухфазное и восстановимое:
//! - намерение удалить блоб фиксируется в `blob_deletions` (`pending`);
//! - файл атомарно перемещается в `<root>/trash/<quarantine_name>` (`quarantined`);
//! - строка `blobs` удаляется после повторной проверки всех владельцев (`deleted`);
//! - файл карантина удаляется вне транзакции, только после этого удаляется
//!   запись очереди;
//! - при старте незавершённые операции продолжаются с сохранённого состояния.
//!
//! Пока строка очереди существует, триггеры БД и `BlobRepo::upsert_in_tx`
//! запрещают новые ссылки. Публикация блоба проверяет файл и снимает строку
//! очереди в той же транзакции, поэтому гонка с записью того же SHA-256
//! приводит либо к отмене удаления, либо к повторной записи файла.

use std::collections::HashSet;

use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::adapters::files::BlobStore;
use crate::adapters::sqlite::{map_db_error, BlobRepo};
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

#[derive(Debug, Default)]
struct DeletionOutcome {
    kind: Option<String>,
    blob_row_removed: bool,
    file_existed: bool,
}

impl GcReport {
    fn record(&mut self, outcome: DeletionOutcome) {
        match outcome.kind.as_deref() {
            Some("orphan") if outcome.blob_row_removed => {
                self.removed_orphan_rows += 1;
                if outcome.file_existed {
                    self.removed_orphan_files += 1;
                } else {
                    self.missing_orphan_files += 1;
                }
            }
            Some("unknown") if outcome.file_existed => {
                self.removed_unknown_files += 1;
            }
            _ => {}
        }
    }
}

const HAS_REFS_SQL: &str = "SELECT ( \
       EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = ?1) \
    OR EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = ?1) \
    OR EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = ?1) \
    OR EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = ?1))";

async fn has_refs(tx: &mut Transaction<'_, Sqlite>, sha256: &str) -> CoreResult<bool> {
    let found: i64 = sqlx::query_scalar(HAS_REFS_SQL)
        .bind(sha256)
        .fetch_one(&mut **tx)
        .await
        .map_err(|err| map_db_error("проверка ссылок на блоб", err))?;
    Ok(found != 0)
}

async fn lock_deletion_row(tx: &mut Transaction<'_, Sqlite>, sha256: &str) -> CoreResult<()> {
    sqlx::query("UPDATE blob_deletions SET updated_at = updated_at WHERE sha256 = ?1")
        .bind(sha256)
        .execute(&mut **tx)
        .await
        .map_err(|err| map_db_error("блокировка строки удаления блоба", err))?;
    Ok(())
}

async fn read_deletion_row(
    tx: &mut Transaction<'_, Sqlite>,
    sha256: &str,
) -> CoreResult<Option<(String, String, String)>> {
    sqlx::query_as("SELECT state, quarantine_name, kind FROM blob_deletions WHERE sha256 = ?1")
        .bind(sha256)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|err| map_db_error("чтение строки удаления блоба", err))
}

async fn restore_if_needed(
    store: &BlobStore,
    sha256: &str,
    quarantine_name: &str,
) -> CoreResult<()> {
    if store.quarantine_exists(quarantine_name)? && !store.exists(sha256)? {
        store.restore_quarantined(quarantine_name, sha256)?;
    }
    Ok(())
}

/// Доводит операцию удаления конкретного блоба до конца, продолжая с
/// сохранённого состояния. Возвращает `Err`, если файловая операция или БД
/// вернули ошибку; строка очереди при этом остаётся для повторной попытки.
async fn process_deletion(
    pool: &SqlitePool,
    store: &BlobStore,
    sha256: &str,
    now: i64,
) -> CoreResult<DeletionOutcome> {
    BlobStore::validate_sha256(sha256)?;
    let mut outcome = DeletionOutcome::default();
    loop {
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT state, quarantine_name, kind FROM blob_deletions WHERE sha256 = ?1",
        )
        .bind(sha256)
        .fetch_optional(pool)
        .await
        .map_err(|err| map_db_error("чтение очереди удаления блобов", err))?;
        let Some((state, quarantine_name, kind)) = row else {
            break;
        };
        BlobStore::validate_quarantine_name(&quarantine_name)?;
        outcome.kind = Some(kind);

        match state.as_str() {
            "pending" => {
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|err| map_db_error("транзакция удаления блоба", err))?;
                lock_deletion_row(&mut tx, sha256).await?;
                let Some((current_state, current_name, current_kind)) =
                    read_deletion_row(&mut tx, sha256).await?
                else {
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация удаления блоба", err))?;
                    break;
                };
                outcome.kind = Some(current_kind);
                if current_state != "pending" {
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация удаления блоба", err))?;
                    continue;
                }
                if has_refs(&mut tx, sha256).await? {
                    restore_if_needed(store, sha256, &current_name).await?;
                    sqlx::query("DELETE FROM blob_deletions WHERE sha256 = ?1")
                        .bind(sha256)
                        .execute(&mut *tx)
                        .await
                        .map_err(|err| map_db_error("отмена удаления блоба", err))?;
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация отмены удаления блоба", err))?;
                    break;
                }
                if store.quarantine_exists(&current_name)?
                    || store.quarantine_blob(sha256, &current_name)?
                {
                    outcome.file_existed = true;
                }
                sqlx::query(
                    "UPDATE blob_deletions SET state = 'quarantined', updated_at = ?2 \
                     WHERE sha256 = ?1",
                )
                .bind(sha256)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("перевод блоба в карантин", err))?;
                tx.commit()
                    .await
                    .map_err(|err| map_db_error("фиксация карантина блоба", err))?;
            }
            "quarantined" => {
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|err| map_db_error("транзакция удаления блоба", err))?;
                lock_deletion_row(&mut tx, sha256).await?;
                let Some((current_state, current_name, current_kind)) =
                    read_deletion_row(&mut tx, sha256).await?
                else {
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация удаления блоба", err))?;
                    break;
                };
                outcome.kind = Some(current_kind);
                if current_state != "quarantined" {
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация удаления блоба", err))?;
                    continue;
                }
                if has_refs(&mut tx, sha256).await? {
                    restore_if_needed(store, sha256, &current_name).await?;
                    sqlx::query("DELETE FROM blob_deletions WHERE sha256 = ?1")
                        .bind(sha256)
                        .execute(&mut *tx)
                        .await
                        .map_err(|err| map_db_error("отмена удаления блоба", err))?;
                    tx.commit()
                        .await
                        .map_err(|err| map_db_error("фиксация отмены удаления блоба", err))?;
                    break;
                }
                let deleted = sqlx::query("DELETE FROM blobs WHERE sha256 = ?1")
                    .bind(sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(|err| map_db_error("удаление строки блоба", err))?;
                if deleted.rows_affected() > 0 {
                    outcome.blob_row_removed = true;
                }
                sqlx::query(
                    "UPDATE blob_deletions SET state = 'deleted', updated_at = ?2 \
                     WHERE sha256 = ?1",
                )
                .bind(sha256)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("фиксация удаления строки блоба", err))?;
                tx.commit()
                    .await
                    .map_err(|err| map_db_error("фиксация удаления строки блоба", err))?;
            }
            "deleted" => {
                if store.quarantine_exists(&quarantine_name)? {
                    outcome.file_existed = true;
                }
                // Физическое удаление выполняется вне транзакции. При ошибке
                // строка остаётся в состоянии `deleted` и будет повторена.
                let _ = store.remove_quarantined(&quarantine_name)?;
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|err| map_db_error("транзакция очистки очереди", err))?;
                lock_deletion_row(&mut tx, sha256).await?;
                let current = read_deletion_row(&mut tx, sha256).await?;
                if matches!(current, Some((ref state, _, _)) if state == "deleted") {
                    sqlx::query(
                        "DELETE FROM blob_deletions WHERE sha256 = ?1 AND state = 'deleted'",
                    )
                    .bind(sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(|err| map_db_error("очистка очереди удаления блобов", err))?;
                }
                tx.commit()
                    .await
                    .map_err(|err| map_db_error("фиксация очистки очереди", err))?;
                break;
            }
            other => {
                return Err(CoreError::Integrity(format!(
                    "неизвестное состояние удаления блоба: {other}"
                )));
            }
        }
    }
    Ok(outcome)
}

async fn plan_known_deletion(
    pool: &SqlitePool,
    sha256: &str,
    quarantine_name: &str,
    cutoff: i64,
    now: i64,
) -> CoreResult<bool> {
    let result = sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         SELECT sha256, ?2, 'orphan', 'pending', ?3, ?3 FROM blobs \
         WHERE sha256 = ?1 AND orphan_since IS NOT NULL AND orphan_since <= ?4 \
           AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = blobs.sha256) \
           AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = blobs.sha256) \
           AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = blobs.sha256) \
            AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = blobs.sha256) \
            AND NOT EXISTS (SELECT 1 FROM imap_stage_blobs s WHERE s.sha256 = blobs.sha256) \
         ON CONFLICT(sha256) DO NOTHING",
    )
    .bind(sha256)
    .bind(quarantine_name)
    .bind(now)
    .bind(cutoff)
    .execute(pool)
    .await
    .map_err(|err| map_db_error("планирование удаления блоба", err))?;
    Ok(result.rows_affected() > 0)
}

async fn plan_unknown_deletion(
    pool: &SqlitePool,
    sha256: &str,
    quarantine_name: &str,
    now: i64,
) -> CoreResult<bool> {
    let result = sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         SELECT ?1, ?2, 'unknown', 'pending', ?3, ?3 \
         WHERE NOT EXISTS (SELECT 1 FROM blobs WHERE sha256 = ?1) \
           AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = ?1) \
           AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.blob_sha256 = ?1) \
           AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = ?1) \
            AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = ?1) \
            AND NOT EXISTS (SELECT 1 FROM imap_stage_blobs s WHERE s.sha256 = ?1) \
         ON CONFLICT(sha256) DO NOTHING",
    )
    .bind(sha256)
    .bind(quarantine_name)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|err| map_db_error("планирование удаления бесхозного файла", err))?;
    Ok(result.rows_affected() > 0)
}

async fn cleanup_orphan_quarantine(pool: &SqlitePool, store: &BlobStore) -> CoreResult<()> {
    let active: HashSet<String> = sqlx::query_scalar("SELECT quarantine_name FROM blob_deletions")
        .fetch_all(pool)
        .await
        .map_err(|err| map_db_error("список карантина блобов", err))?
        .into_iter()
        .collect();
    for name in store.list_quarantine_names()? {
        if !active.contains(&name) {
            let _ = store.remove_quarantined(&name)?;
        }
    }
    Ok(())
}

/// Полный цикл: очистка `.part`, восстановление незавершённых удалений,
/// пометка сирот, удаление истёкших сирот и файлов без записи в БД.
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

    let pending_shas: Vec<String> =
        sqlx::query_scalar("SELECT sha256 FROM blob_deletions ORDER BY created_at, sha256")
            .fetch_all(pool)
            .await
            .map_err(|err| map_db_error("список незавершённых удалений блобов", err))?;
    for sha in pending_shas {
        let outcome = process_deletion(pool, store, &sha, now).await?;
        report.record(outcome);
    }

    report.marked_orphans = repo.mark_orphans(now).await?;

    let cutoff = now - ORPHAN_WINDOW_SECS;
    let due = repo.list_orphans_due(cutoff).await?;
    for blob in due {
        let sha = blob.sha256;
        let quarantine_name = BlobStore::new_quarantine_name(&sha)?;
        if !plan_known_deletion(pool, &sha, &quarantine_name, cutoff, now).await? {
            continue;
        }
        let outcome = process_deletion(pool, store, &sha, now).await?;
        report.record(outcome);
    }

    // Файлы, для которых нет строки в blobs (например, авария после rename,
    // но до фиксации метаданных). Храним те же 24 часа.
    let known: HashSet<String> = repo.list_sha256().await?.into_iter().collect();
    for file in store.list_blob_files()? {
        if known.contains(&file.sha256) || file.modified_unix > cutoff {
            continue;
        }
        let quarantine_name = BlobStore::new_quarantine_name(&file.sha256)?;
        if !plan_unknown_deletion(pool, &file.sha256, &quarantine_name, now).await? {
            continue;
        }
        let outcome = process_deletion(pool, store, &file.sha256, now).await?;
        report.record(outcome);
    }

    cleanup_orphan_quarantine(pool, store).await?;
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
