mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::*;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::sqlite::{search_messages, BlobRepo, MessageRepo, SearchFilter};
use rustmail_core::services::maintenance::{
    collect_garbage, recover_storage, verify_referenced_blobs, ORPHAN_WINDOW_SECS,
    TEMP_FILE_MAX_AGE_SECS,
};
use rustmail_core::CoreError;

const NOW: i64 = 1_800_000_000;

fn real_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

async fn store_file(env: &TempEnv, store: &BlobStore, data: &[u8]) -> (String, i64) {
    let blob = store.put(data).unwrap();
    BlobRepo::new(env.pool.clone())
        .upsert(&blob.sha256, blob.size as i64, NOW)
        .await
        .unwrap();
    (blob.sha256, blob.size as i64)
}

#[tokio::test]
async fn orphan_is_kept_during_24h_window_and_removed_after() {
    let env = TempEnv::new("gc-window").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = store_file(&env, &store, b"orphan data").await;

    let report = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.marked_orphans, 1);
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&sha).unwrap());

    // Через 23 часа сирота ещё защищена.
    let report = collect_garbage(&env.pool, &store, NOW + 23 * 3600)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&sha).unwrap());
    assert!(BlobRepo::new(env.pool.clone())
        .get(&sha)
        .await
        .unwrap()
        .is_some());

    // Ровно на границе окна (cutoff >= orphan_since) сирота удаляется.
    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert_eq!(report.removed_orphan_files, 1);
    assert!(!store.exists(&sha).unwrap());
    assert!(BlobRepo::new(env.pool.clone())
        .get(&sha)
        .await
        .unwrap()
        .is_none());

    env.cleanup().await;
}

#[tokio::test]
async fn referenced_blob_is_never_marked_or_removed() {
    let env = TempEnv::new("gc-ref").await;
    let (_, _) = seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let blob = store.put(b"message body bytes").unwrap();

    let messages = MessageRepo::new(env.pool.clone());
    let mut msg = new_message("acc-1", "Письмо", "Alice", 1);
    msg.blob_sha256 = Some(blob.sha256.clone());
    let created = messages
        .create_with_blob(&msg, Some(blob.size as i64))
        .await
        .unwrap();

    let report = collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.marked_orphans, 0);
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&blob.sha256).unwrap());
    let row = BlobRepo::new(env.pool.clone())
        .get(&blob.sha256)
        .await
        .unwrap()
        .unwrap();
    assert!(row.orphan_since.is_none());

    // Ссылку из outbox (собранный MIME) GC тоже обязан уважать.
    let outbox_blob = store.put(b"raw mime").unwrap();
    BlobRepo::new(env.pool.clone())
        .upsert(&outbox_blob.sha256, outbox_blob.size as i64, NOW)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO outbox(account_id, payload, raw_sha256, send_at, state, message_id_header, \
         created_at, updated_at) VALUES (?1, '{}', ?2, ?3, 'queued', '<x@example.com>', ?3, ?3)",
    )
    .bind("acc-1")
    .bind(&outbox_blob.sha256)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    let report = collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&outbox_blob.sha256).unwrap());

    // После удаления письма блоб становится сиротой, но удаляется только по окну.
    assert!(messages.delete(created.id).await.unwrap());
    collect_garbage(&env.pool, &store, NOW + 20 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert!(
        store.exists(&blob.sha256).unwrap(),
        "окно защиты начинается с этого запуска"
    );
    collect_garbage(&env.pool, &store, NOW + 21 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert!(!store.exists(&blob.sha256).unwrap());

    // Outbox-ссылка продолжает защищать свой блоб.
    assert!(store.exists(&outbox_blob.sha256).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn unknown_file_without_db_row_follows_24h_policy() {
    let env = TempEnv::new("gc-unknown").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let blob = store.put(b"file without metadata").unwrap();
    // Строки в blobs нет.

    let now = real_now();
    let report = collect_garbage(&env.pool, &store, now).await.unwrap();
    assert_eq!(report.removed_unknown_files, 0);
    assert!(store.exists(&blob.sha256).unwrap());

    let report = collect_garbage(&env.pool, &store, now + 23 * 3600)
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 0);
    assert!(store.exists(&blob.sha256).unwrap());

    let report = collect_garbage(&env.pool, &store, now + ORPHAN_WINDOW_SECS + 60)
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 1);
    assert!(!store.exists(&blob.sha256).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn stale_part_files_are_cleaned_by_separate_policy() {
    let env = TempEnv::new("gc-part").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let part = store.tmp_dir().join("999-0.part");
    std::fs::write(&part, b"half written").unwrap();
    let now = real_now();

    let report = collect_garbage(&env.pool, &store, now).await.unwrap();
    assert_eq!(report.removed_temp_files, 0);
    assert!(part.exists());

    let report = collect_garbage(&env.pool, &store, now + TEMP_FILE_MAX_AGE_SECS + 60)
        .await
        .unwrap();
    assert_eq!(report.removed_temp_files, 1);
    assert!(!part.exists());

    env.cleanup().await;
}

#[tokio::test]
async fn crash_between_file_write_and_metadata_creates_no_broken_message() {
    let env = TempEnv::new("gc-crash").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let messages = MessageRepo::new(env.pool.clone());

    // Авария: файл записан, но строки blobs и письма нет.
    let blob = store.put(b"raw message after crash").unwrap();
    let mut msg = new_message("acc-1", "Авария", "Alice", 1);
    msg.blob_sha256 = Some(blob.sha256.clone());

    // Письмо, ссылающееся на незарегистрированный блоб, отклоняется FK.
    let failed = messages.create(&msg).await;
    assert!(matches!(failed, Err(CoreError::Integrity(_))));
    assert!(messages
        .list_by_account("acc-1", 10, 0)
        .await
        .unwrap()
        .is_empty());

    // Восстановление не удаляет свежий файл.
    let report = recover_storage(&env.pool, &store, real_now())
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 0);
    assert!(store.exists(&blob.sha256).unwrap());

    // Повторный запуск восстановления безопасен и идемпотентен.
    let again = recover_storage(&env.pool, &store, real_now())
        .await
        .unwrap();
    assert_eq!(again.removed_unknown_files, 0);
    assert!(store.exists(&blob.sha256).unwrap());

    // Штатный путь: регистрация блоба и письма одной транзакцией.
    let created = messages
        .create_with_blob(&msg, Some(blob.size as i64))
        .await
        .unwrap();
    assert_eq!(created.blob_sha256.as_deref(), Some(blob.sha256.as_str()));
    assert_eq!(store.get(&blob.sha256).unwrap(), b"raw message after crash");

    // Восстановление больше не считает этот файл бесхозным.
    let report = recover_storage(&env.pool, &store, real_now() + 100 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 0);
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&blob.sha256).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn crash_between_row_delete_and_file_delete_is_recoverable() {
    let env = TempEnv::new("gc-crash-delete").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let blob = store.put(b"row gone, file remains").unwrap();

    // Сценарий 1: строка удалена, файл остался без записи в БД.
    let report = recover_storage(&env.pool, &store, real_now())
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 0, "файл ещё в окне защиты");
    let report = recover_storage(&env.pool, &store, real_now() + ORPHAN_WINDOW_SECS + 60)
        .await
        .unwrap();
    assert_eq!(report.removed_unknown_files, 1);
    assert!(!store.exists(&blob.sha256).unwrap());

    // Сценарий 2: строка-сирота есть, файла уже нет. Первый запуск только
    // помечает сироту (orphan_since = now), окно защиты действует с этого момента.
    let sha = "c".repeat(64);
    let repo = BlobRepo::new(env.pool.clone());
    repo.upsert(&sha, 10, NOW).await.unwrap();
    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.marked_orphans, 1);
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(repo.get(&sha).await.unwrap().is_some());

    // Следующий запуск после истечения окна удаляет строку; файла не было.
    let report = collect_garbage(&env.pool, &store, NOW + 2 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert_eq!(report.missing_orphan_files, 1);
    assert!(repo.get(&sha).await.unwrap().is_none());

    // Повторный запуск ничего не портит и ничего не находит.
    let repeat = collect_garbage(&env.pool, &store, NOW + 3 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(repeat, Default::default());

    env.cleanup().await;
}

#[tokio::test]
async fn verify_referenced_blobs_marks_damaged_and_keeps_good() {
    let env = TempEnv::new("gc-verify").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let messages = MessageRepo::new(env.pool.clone());
    let blobs = BlobRepo::new(env.pool.clone());

    let good = store.put(b"good message").unwrap();
    let mut msg_good = new_message("acc-1", "Хорошее", "Alice", 1);
    msg_good.blob_sha256 = Some(good.sha256.clone());
    messages
        .create_with_blob(&msg_good, Some(good.size as i64))
        .await
        .unwrap();

    let bad = store.put(b"bad message").unwrap();
    let mut msg_bad = new_message("acc-1", "Плохое", "Alice", 2);
    msg_bad.blob_sha256 = Some(bad.sha256.clone());
    messages
        .create_with_blob(&msg_bad, Some(bad.size as i64))
        .await
        .unwrap();
    // Имитация повреждения на диске.
    std::fs::write(store.blob_path(&bad.sha256).unwrap(), b"corrupted").unwrap();

    let damaged = verify_referenced_blobs(&env.pool, &store, NOW)
        .await
        .unwrap();
    assert_eq!(damaged, 1);
    assert_eq!(blobs.get(&good.sha256).await.unwrap().unwrap().state, "ok");
    assert_eq!(
        blobs.get(&good.sha256).await.unwrap().unwrap().verified_at,
        Some(NOW)
    );
    assert_eq!(
        blobs.get(&bad.sha256).await.unwrap().unwrap().state,
        "damaged"
    );

    // Поиск продолжает работать независимо от состояния блобов.
    let hits = search_messages(
        &env.pool,
        "Хорошее",
        &SearchFilter {
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(hits.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn draft_attachment_blob_is_referenced_until_attachment_removed() {
    let env = TempEnv::new("gc-draft-attachment").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, size) = store_file(&env, &store, b"draft attachment data").await;

    sqlx::query(
        "INSERT INTO accounts (id, email, display_name, kind, auth_kind, username, secret_ref, \
         created_at, updated_at) VALUES ('acc', 'a@example.com', 'A', 'imap', 'password', 'a', 'r', 1, 1)",
    )
    .execute(&env.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO drafts (id, account_id, message_id, created_at, updated_at) \
         VALUES ('d1', 'acc', '<m1@x>', 1, 1)",
    )
    .execute(&env.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO draft_attachments (draft_id, blob_sha256, file_name, mime_type, size, created_at) \
         VALUES ('d1', ?1, 'a.txt', 'text/plain', ?2, 1)",
    )
    .bind(&sha)
    .bind(size)
    .execute(&env.pool)
    .await
    .unwrap();

    // Пока вложение существует, blob не сирота.
    let report = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.marked_orphans, 0);
    assert_eq!(
        BlobRepo::new(env.pool.clone())
            .get(&sha)
            .await
            .unwrap()
            .unwrap()
            .orphan_since,
        None
    );
    assert_eq!(
        verify_referenced_blobs(&env.pool, &store, NOW)
            .await
            .unwrap(),
        0
    );

    // После удаления вложения blob становится сиротой и удаляется по окну.
    sqlx::query("DELETE FROM draft_attachments WHERE blob_sha256 = ?1")
        .bind(&sha)
        .execute(&env.pool)
        .await
        .unwrap();
    let report = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.marked_orphans, 1);
    assert_eq!(report.removed_orphan_rows, 0);

    // Используемый другим вложением blob не трогается.
    let (other_sha, other_size) = store_file(&env, &store, b"still used").await;
    sqlx::query(
        "INSERT INTO draft_attachments (draft_id, blob_sha256, file_name, mime_type, size, created_at) \
         VALUES ('d1', ?1, 'b.txt', 'text/plain', ?2, 1)",
    )
    .bind(&other_sha)
    .bind(other_size)
    .execute(&env.pool)
    .await
    .unwrap();
    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS + 1)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert!(!store.exists(&sha).unwrap());
    assert!(store.exists(&other_sha).unwrap());
    assert!(BlobRepo::new(env.pool.clone())
        .get(&other_sha)
        .await
        .unwrap()
        .is_some());

    env.cleanup().await;
}

async fn put_registered(env: &TempEnv, store: &BlobStore, data: &[u8]) -> (String, i64) {
    let blob = store.put(data).unwrap();
    BlobRepo::new(env.pool.clone())
        .upsert(&blob.sha256, blob.size as i64, NOW)
        .await
        .unwrap();
    (blob.sha256, blob.size as i64)
}

async fn make_old_orphan(env: &TempEnv, store: &BlobStore, data: &[u8]) -> (String, i64) {
    let (sha, size) = put_registered(env, store, data).await;
    sqlx::query("UPDATE blobs SET orphan_since = ?2 WHERE sha256 = ?1")
        .bind(&sha)
        .bind(NOW - ORPHAN_WINDOW_SECS - 10)
        .execute(&env.pool)
        .await
        .unwrap();
    (sha, size)
}

async fn message_with_blob(
    pool: &sqlx::SqlitePool,
    account: &str,
    uid: i64,
    sha: &str,
    size: i64,
) -> i64 {
    let mut msg = new_message(account, &format!("Тема {uid}"), "Alice", uid);
    msg.blob_sha256 = Some(sha.to_string());
    MessageRepo::new(pool.clone())
        .create_with_blob(&msg, Some(size))
        .await
        .unwrap()
        .id
}

async fn deletion_row_count(pool: &sqlx::SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM blob_deletions")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn gc_single_reference_blob_is_not_deleted() {
    let env = TempEnv::new("blob-gc-single-ref").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, size) = put_registered(&env, &store, b"single ref").await;
    message_with_blob(&env.pool, "acc-1", 1, &sha, size).await;

    let report = collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&sha).unwrap());
    assert!(BlobRepo::new(env.pool.clone())
        .get(&sha)
        .await
        .unwrap()
        .is_some());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_blob_with_multiple_refs_survives_until_last_ref_removed() {
    let env = TempEnv::new("blob-gc-multi-ref").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, size) = put_registered(&env, &store, b"same content").await;
    let first = message_with_blob(&env.pool, "acc-1", 1, &sha, size).await;
    let second = message_with_blob(&env.pool, "acc-1", 2, &sha, size).await;

    MessageRepo::new(env.pool.clone())
        .delete(first)
        .await
        .unwrap();
    let report = collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.marked_orphans, 0);
    assert!(store.exists(&sha).unwrap());

    MessageRepo::new(env.pool.clone())
        .delete(second)
        .await
        .unwrap();
    let report = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.marked_orphans, 1);
    assert!(store.exists(&sha).unwrap());

    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert_eq!(report.removed_orphan_files, 1);
    assert!(!store.exists(&sha).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_blob_is_deleted_after_last_reference_removed() {
    let env = TempEnv::new("blob-gc-last-ref").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, size) = put_registered(&env, &store, b"last reference").await;
    let id = message_with_blob(&env.pool, "acc-1", 1, &sha, size).await;
    MessageRepo::new(env.pool.clone()).delete(id).await.unwrap();

    let report = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.marked_orphans, 1);
    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert!(!store.exists(&sha).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_blob_used_by_message_and_attachment_is_kept() {
    let env = TempEnv::new("blob-gc-message-attachment").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, size) = put_registered(&env, &store, b"shared message attachment").await;
    let message_id = message_with_blob(&env.pool, "acc-1", 1, &sha, size).await;
    sqlx::query(
        "INSERT INTO attachments(message_id, part_path, filename, mime, size, is_inline, blob_sha256) \
         VALUES (?1, '1.2', 'a.bin', 'application/octet-stream', ?2, 0, ?3)",
    )
    .bind(message_id)
    .bind(size)
    .bind(&sha)
    .execute(&env.pool)
    .await
    .unwrap();

    // Удалили вложение — письмо всё ещё держит блоб.
    sqlx::query("DELETE FROM attachments WHERE message_id = ?1")
        .bind(message_id)
        .execute(&env.pool)
        .await
        .unwrap();
    collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert!(store.exists(&sha).unwrap());

    // Вернули вложение и удалили письмо — вложение держит блоб, пока есть.
    sqlx::query(
        "INSERT INTO attachments(message_id, part_path, filename, mime, size, is_inline, blob_sha256) \
         VALUES (?1, '1.2', 'a.bin', 'application/octet-stream', ?2, 0, ?3)",
    )
    .bind(message_id)
    .bind(size)
    .bind(&sha)
    .execute(&env.pool)
    .await
    .unwrap();
    MessageRepo::new(env.pool.clone())
        .delete(message_id)
        .await
        .unwrap();
    // ON DELETE CASCADE удалил вложение — последняя ссылка ушла.
    collect_garbage(&env.pool, &store, NOW).await.unwrap();
    let report = collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert!(!store.exists(&sha).unwrap());

    // Вложение держит блоб, даже если тело письма ссылается на другой blob.
    let (body_sha, body_size) = put_registered(&env, &store, b"message body").await;
    let (attach_sha, attach_size) = put_registered(&env, &store, b"attachment only").await;
    let msg = message_with_blob(&env.pool, "acc-1", 2, &body_sha, body_size).await;
    sqlx::query(
        "INSERT INTO attachments(message_id, part_path, filename, mime, size, is_inline, blob_sha256) \
         VALUES (?1, '1.2', 'a.bin', 'application/octet-stream', ?2, 0, ?3)",
    )
    .bind(msg)
    .bind(attach_size)
    .bind(&attach_sha)
    .execute(&env.pool)
    .await
    .unwrap();
    collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert!(store.exists(&attach_sha).unwrap());
    assert!(store.exists(&body_sha).unwrap());

    sqlx::query("DELETE FROM attachments WHERE message_id = ?1")
        .bind(msg)
        .execute(&env.pool)
        .await
        .unwrap();
    collect_garbage(&env.pool, &store, NOW + ORPHAN_WINDOW_SECS + 1)
        .await
        .unwrap();
    collect_garbage(&env.pool, &store, NOW + 2 * ORPHAN_WINDOW_SECS + 1)
        .await
        .unwrap();
    assert!(!store.exists(&attach_sha).unwrap());
    assert!(store.exists(&body_sha).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_draft_and_outbox_blobs_are_kept_while_referenced() {
    let env = TempEnv::new("blob-gc-draft-outbox").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();

    let (draft_sha, draft_size) = put_registered(&env, &store, b"draft attachment").await;
    sqlx::query(
        "INSERT INTO drafts (id, account_id, message_id, created_at, updated_at) \
         VALUES ('d1', 'acc-1', '<m1@x>', 1, 1)",
    )
    .execute(&env.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO draft_attachments (draft_id, blob_sha256, file_name, mime_type, size, created_at) \
         VALUES ('d1', ?1, 'a.txt', 'text/plain', ?2, 1)",
    )
    .bind(&draft_sha)
    .bind(draft_size)
    .execute(&env.pool)
    .await
    .unwrap();

    let (outbox_sha, _) = put_registered(&env, &store, b"outbox raw mime").await;
    sqlx::query(
        "INSERT INTO outbox(account_id, payload, raw_sha256, send_at, state, message_id_header, \
         created_at, updated_at) VALUES ('acc-1', '{}', ?1, ?2, 'queued', '<x@example.com>', ?2, ?2)",
    )
    .bind(&outbox_sha)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    let report = collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
        .await
        .unwrap();
    assert_eq!(report.marked_orphans, 0);
    assert_eq!(report.removed_orphan_rows, 0);
    assert!(store.exists(&draft_sha).unwrap());
    assert!(store.exists(&outbox_sha).unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_repeated_run_is_idempotent() {
    let env = TempEnv::new("blob-gc-repeat").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = make_old_orphan(&env, &store, b"idempotent").await;

    let first = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(first.removed_orphan_rows, 1);
    let second = collect_garbage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(second, Default::default());
    assert!(!store.exists(&sha).unwrap());
    assert_eq!(deletion_row_count(&env.pool).await, 0);

    env.cleanup().await;
}

#[tokio::test]
async fn gc_database_error_prevents_physical_deletion() {
    let env = TempEnv::new("blob-gc-db-error").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = make_old_orphan(&env, &store, b"db unavailable").await;
    env.pool.close().await;

    let result = collect_garbage(&env.pool, &store, NOW).await;
    assert!(result.is_err());
    assert!(store.exists(&sha).unwrap());

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[tokio::test]
async fn gc_file_delete_error_leaves_retryable_state() {
    let env = TempEnv::new("blob-gc-fs-error").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = make_old_orphan(&env, &store, b"fs failure").await;
    let name = BlobStore::new_quarantine_name(&sha).unwrap();
    assert!(store.quarantine_blob(&sha, &name).unwrap());
    sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         VALUES (?1, ?2, 'orphan', 'quarantined', ?3, ?3)",
    )
    .bind(&sha)
    .bind(&name)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    // Подменяем файл карантина каталогом: удаление обязано упасть.
    let trash_path = store.trash_dir().join(&name);
    std::fs::remove_file(&trash_path).unwrap();
    std::fs::create_dir(&trash_path).unwrap();

    let result = recover_storage(&env.pool, &store, NOW).await;
    assert!(result.is_err());
    let state: String = sqlx::query_scalar("SELECT state FROM blob_deletions WHERE sha256 = ?1")
        .bind(&sha)
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(state, "deleted");
    assert_eq!(deletion_row_count(&env.pool).await, 1);
    assert!(BlobRepo::new(env.pool.clone())
        .get(&sha)
        .await
        .unwrap()
        .is_none());

    // Устраняем причину сбоя — каталог заменяем файлом карантина.
    std::fs::remove_dir(&trash_path).unwrap();
    std::fs::write(&trash_path, b"fs failure").unwrap();
    let report = recover_storage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.removed_temp_files, 0);
    assert!(!trash_path.exists());
    assert_eq!(deletion_row_count(&env.pool).await, 0);

    env.cleanup().await;
}

#[tokio::test]
async fn gc_crash_after_intent_before_file_move_is_recovered() {
    let env = TempEnv::new("blob-gc-crash-intent").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = make_old_orphan(&env, &store, b"crash after intent").await;
    let name = BlobStore::new_quarantine_name(&sha).unwrap();
    sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         VALUES (?1, ?2, 'orphan', 'pending', ?3, ?3)",
    )
    .bind(&sha)
    .bind(&name)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    let report = recover_storage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.removed_orphan_rows, 1);
    assert_eq!(report.removed_orphan_files, 1);
    assert!(!store.exists(&sha).unwrap());
    assert!(!store.trash_dir().join(&name).exists());
    assert_eq!(deletion_row_count(&env.pool).await, 0);
    assert!(BlobRepo::new(env.pool.clone())
        .get(&sha)
        .await
        .unwrap()
        .is_none());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_crash_after_file_removal_before_queue_cleanup_is_recovered() {
    let env = TempEnv::new("blob-gc-crash-cleanup").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let (sha, _) = put_registered(&env, &store, b"crash before queue cleanup").await;
    let name = BlobStore::new_quarantine_name(&sha).unwrap();
    // Имитация: файл уже в карантине и удалён, строка blobs удалена,
    // но запись очереди осталась (авария до её очистки).
    assert!(store.quarantine_blob(&sha, &name).unwrap());
    assert!(store.remove_quarantined(&name).unwrap());
    sqlx::query("DELETE FROM blobs WHERE sha256 = ?1")
        .bind(&sha)
        .execute(&env.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         VALUES (?1, ?2, 'orphan', 'deleted', ?3, ?3)",
    )
    .bind(&sha)
    .bind(&name)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    let report = recover_storage(&env.pool, &store, NOW).await.unwrap();
    assert_eq!(report.removed_temp_files, 0);
    assert_eq!(deletion_row_count(&env.pool).await, 0);
    assert!(!store.exists(&sha).unwrap());
    assert!(!store.trash_dir().join(&name).exists());

    env.cleanup().await;
}

#[tokio::test]
async fn gc_rewriting_same_sha_during_gc_keeps_actual_file() {
    let env = TempEnv::new("blob-gc-reuse-sha").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let data = b"rewrite during gc";
    let (sha, size) = make_old_orphan(&env, &store, data).await;
    let name = BlobStore::new_quarantine_name(&sha).unwrap();
    // GC уже убрал старый файл в карантин и удалил строку blobs, но карантин
    // ещё не очищен. Писатель повторяет тот же SHA-256.
    assert!(store.quarantine_blob(&sha, &name).unwrap());
    sqlx::query("DELETE FROM blobs WHERE sha256 = ?1")
        .bind(&sha)
        .execute(&env.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         VALUES (?1, ?2, 'orphan', 'deleted', ?3, ?3)",
    )
    .bind(&sha)
    .bind(&name)
    .bind(NOW)
    .execute(&env.pool)
    .await
    .unwrap();

    let blob = BlobRepo::put_and_register(&env.pool, &store, data, NOW + 1)
        .await
        .unwrap();
    assert_eq!(blob.sha256, sha);
    let id = message_with_blob(&env.pool, "acc-1", 1, &sha, size).await;

    let _ = collect_garbage(&env.pool, &store, NOW + 2).await.unwrap();
    assert!(store.exists(&sha).unwrap());
    assert_eq!(store.get(&sha).unwrap(), data);
    assert!(!store.trash_dir().join(&name).exists());
    let message = MessageRepo::new(env.pool.clone())
        .get(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(message.blob_sha256.as_deref(), Some(sha.as_str()));

    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gc_parallel_reference_creation_never_loses_used_blob() {
    let env = TempEnv::new("blob-gc-parallel-ref").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let store = BlobStore::open(env.data_dir()).unwrap();

    for i in 0..10u8 {
        let data = format!("parallel ref {i}");
        let (sha, size) = make_old_orphan(&env, &store, data.as_bytes()).await;
        let pool_gc = env.pool.clone();
        let store_gc = store.clone();
        let pool_write = env.pool.clone();
        let store_write = store.clone();
        let data_write = data.clone();
        let gc = collect_garbage(&pool_gc, &store_gc, NOW);
        let write = async {
            let blob =
                BlobRepo::put_and_register(&pool_write, &store_write, data_write.as_bytes(), NOW)
                    .await
                    .unwrap();
            assert_eq!(blob.sha256, sha);
            message_with_blob(&pool_write, "acc-1", i as i64 + 1, &sha, size).await
        };
        let (gc_result, message_id) = tokio::join!(gc, write);
        gc_result.unwrap();
        assert!(store.exists(&sha).unwrap());
        assert_eq!(store.get(&sha).unwrap(), data.as_bytes());
        assert!(MessageRepo::new(env.pool.clone())
            .get(message_id)
            .await
            .unwrap()
            .unwrap()
            .blob_sha256
            .is_some());
        // Следующий GC не должен удалить используемый блоб.
        collect_garbage(&env.pool, &store, NOW + 10 * ORPHAN_WINDOW_SECS)
            .await
            .unwrap();
        assert!(store.exists(&sha).unwrap());
    }

    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gc_two_parallel_runs_do_not_corrupt_state() {
    let env = TempEnv::new("blob-gc-parallel").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let mut shas = Vec::new();
    for i in 0..8u8 {
        let data = format!("parallel gc {i}");
        shas.push(make_old_orphan(&env, &store, data.as_bytes()).await.0);
    }

    let (first, second) = tokio::join!(
        collect_garbage(&env.pool, &store, NOW),
        collect_garbage(&env.pool, &store, NOW)
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(
        first.removed_orphan_rows + second.removed_orphan_rows,
        shas.len() as u64
    );
    for sha in &shas {
        assert!(!store.exists(sha).unwrap());
        assert!(BlobRepo::new(env.pool.clone())
            .get(sha)
            .await
            .unwrap()
            .is_none());
    }
    assert_eq!(deletion_row_count(&env.pool).await, 0);

    env.cleanup().await;
}

#[tokio::test]
async fn gc_tampered_quarantine_name_cannot_delete_outside_store() {
    let env = TempEnv::new("blob-gc-traversal").await;
    let store = BlobStore::open(env.data_dir()).unwrap();
    let outside = env.dir.join("outside.txt");
    std::fs::write(&outside, b"must stay").unwrap();

    let sha = "a".repeat(64);
    sqlx::query(
        "INSERT INTO blob_deletions(sha256, quarantine_name, kind, state, created_at, updated_at) \
         VALUES (?1, '../outside.txt', 'orphan', 'deleted', 1, 1)",
    )
    .bind(&sha)
    .execute(&env.pool)
    .await
    .unwrap();

    assert!(store.remove_quarantined("../outside.txt").is_err());
    assert!(store.quarantine_blob(&sha, "../outside.txt").is_err());
    assert!(recover_storage(&env.pool, &store, NOW).await.is_err());
    assert_eq!(std::fs::read(&outside).unwrap(), b"must stay");
    assert_eq!(deletion_row_count(&env.pool).await, 1);

    // Некорректный SHA тоже отклоняется и не выводит путь за пределы BlobStore.
    let bad_sha = "../../outside".to_string();
    assert!(store.blob_path(&bad_sha).is_err());
    assert!(BlobStore::new_quarantine_name(&bad_sha).is_err());

    env.cleanup().await;
}
