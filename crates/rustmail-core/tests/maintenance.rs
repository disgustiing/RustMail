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
