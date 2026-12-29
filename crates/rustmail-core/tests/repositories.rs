mod common;

use std::borrow::Cow;
use std::sync::atomic::Ordering;

use common::*;
use rustmail_core::adapters::sqlite::{
    AccountRepo, BlobRepo, DraftRepo, MailboxRepo, MessageRepo, NewAttachment, SettingsRepo,
    SyncState,
};
use rustmail_core::domain::draft::{BodyFormat, Draft, DraftContent};
use rustmail_core::domain::message::Address;
use rustmail_core::CoreError;

#[tokio::test]
async fn старая_база_мигрирует_без_потери_неоднозначных_писем() {
    let dir = std::env::temp_dir().join(format!(
        "rustmail-legacy-imap-migration-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let pool = rustmail_core::db::open_pool(&dir.join("rustmail.db"))
        .await
        .unwrap();
    let migrator = &rustmail_core::db::MIGRATOR;
    let imap_location_migration = migrator
        .migrations
        .iter()
        .position(|migration| migration.version == 16)
        .expect("миграция IMAP locations должна существовать");
    let previous = sqlx::migrate::Migrator {
        migrations: Cow::Owned(migrator.migrations[..imap_location_migration].to_vec()),
        ignore_missing: migrator.ignore_missing,
        locking: migrator.locking,
        no_tx: migrator.no_tx,
        table_name: migrator.table_name.clone(),
        create_schemas: migrator.create_schemas.clone(),
    };
    previous.run(&pool).await.unwrap();
    let (account, inbox) = seed_account_mailbox(&pool, "acc-legacy").await;
    sqlx::query("INSERT INTO drafts (id, account_id, message_id, subject, body, created_at, updated_at) VALUES ('legacy-draft', ?, '<legacy-draft@rustmail.local>', 'draft', 'local body', 1, 1)")
        .bind(&account.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO draft_attachments (draft_id, blob_sha256, file_name, mime_type, size, created_at) VALUES ('legacy-draft', ?, 'file.bin', 'application/octet-stream', 3, 1)")
        .bind("a".repeat(64))
        .execute(&pool)
        .await
        .unwrap();
    let other = MailboxRepo::new(pool.clone())
        .create(&sample_mailbox(&account.id, "Other"))
        .await
        .unwrap();
    let repo = MessageRepo::new(pool.clone());
    let certain = repo
        .create(&new_message(&account.id, "Known", "Sender", 10))
        .await
        .unwrap();
    repo.add_label(certain.id, inbox.id).await.unwrap();
    let ambiguous = repo
        .create(&new_message(&account.id, "Ambiguous", "Sender", 11))
        .await
        .unwrap();
    repo.add_label(ambiguous.id, inbox.id).await.unwrap();
    repo.add_label(ambiguous.id, other.id).await.unwrap();
    assert!(repo.imap_location(certain.id).await.is_err());
    rustmail_core::db::migrate(&pool).await.unwrap();
    rustmail_core::db::migrate(&pool).await.unwrap();
    let migrated_draft = pool.get("legacy-draft").await.unwrap().unwrap();
    assert_eq!(
        migrated_draft.send_state,
        rustmail_core::domain::draft::DraftSendState::Active
    );
    assert_eq!(migrated_draft.body, "local body");
    assert_eq!(migrated_draft.content_revision, 0);
    assert!(migrated_draft.copy_operation_id.is_none());
    assert!(!migrated_draft.recovery_required);
    assert_eq!(
        pool.list_attachments("legacy-draft").await.unwrap().len(),
        1
    );
    assert_eq!(
        repo.imap_location(certain.id)
            .await
            .unwrap()
            .unwrap()
            .mailbox_id,
        inbox.id
    );
    assert!(repo.imap_location(ambiguous.id).await.unwrap().is_none());
    assert_eq!(
        repo.labels_for_message(ambiguous.id).await.unwrap().len(),
        2
    );
    assert!(repo.get(certain.id).await.unwrap().is_some());
    assert!(repo.get(ambiguous.id).await.unwrap().is_some());
    let collision = repo
        .create_imap_with_blob(
            &new_message(&account.id, "Other", "Sender", 10),
            None,
            other.id,
        )
        .await
        .unwrap();
    assert_ne!(collision.id, certain.id);
    assert!(repo
        .create_imap_with_blob(
            &new_message(&account.id, "Again", "Sender", 10),
            None,
            other.id
        )
        .await
        .is_err());
    pool.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn подготовленные_imap_блобы_не_помечаются_сиротами() {
    let env = TempEnv::new("imap-stage-blobs").await;
    let (_, mailbox) = seed_account_mailbox(&env.pool, "acc-stage-blobs").await;
    let blobs = BlobRepo::new(env.pool.clone());
    let sha = "a".repeat(64);
    blobs.upsert(&sha, 10, 100).await.unwrap();
    sqlx::query("INSERT INTO imap_sync_stage(run_id, mailbox_id, uid, payload) VALUES ('run', ?1, 1, x'00')")
        .bind(mailbox.id).execute(&env.pool).await.unwrap();
    sqlx::query("INSERT INTO imap_stage_blobs(run_id, mailbox_id, sha256) VALUES ('run', ?1, ?2)")
        .bind(mailbox.id)
        .bind(&sha)
        .execute(&env.pool)
        .await
        .unwrap();
    assert_eq!(blobs.mark_orphans(200).await.unwrap(), 0);
    assert!(blobs.list_orphans_due(300).await.unwrap().is_empty());
    sqlx::query("DELETE FROM imap_stage_blobs WHERE run_id = 'run'")
        .execute(&env.pool)
        .await
        .unwrap();
    assert_eq!(blobs.mark_orphans(201).await.unwrap(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn account_crud_and_sync_state() {
    let env = TempEnv::new("accounts").await;
    let repo = AccountRepo::new(env.pool.clone());

    let mut account = sample_account("acc-1");
    account.gmail_history_id = account.gmail_history_id.take();
    let created = repo.create(&account).await.unwrap();
    assert_eq!(created, account);

    let loaded = repo.get("acc-1").await.unwrap().unwrap();
    assert_eq!(loaded.email, "acc-1@example.com");
    assert_eq!(repo.list().await.unwrap().len(), 1);

    account.display_name = Some("Новое имя".into());
    account.updated_at = 1_700_000_100;
    assert!(repo.update(&account).await.unwrap());
    assert_eq!(
        repo.get("acc-1")
            .await
            .unwrap()
            .unwrap()
            .display_name
            .as_deref(),
        Some("Новое имя")
    );

    let state = SyncState {
        account_id: "acc-1".into(),
        gmail_history_id: Some("12345".into()),
        gmail_history_synced_at: Some(1_700_000_200),
        gmail_full_sync_at: Some(1_700_000_000),
    };
    assert!(repo.update_sync_state(&state).await.unwrap());
    assert_eq!(repo.get_sync_state("acc-1").await.unwrap().unwrap(), state);

    // Уникальность email.
    let duplicate = repo.create(&sample_account("acc-1")).await;
    assert!(matches!(duplicate, Err(CoreError::Integrity(_))));

    assert!(repo.delete("acc-1").await.unwrap());
    assert!(!repo.delete("acc-1").await.unwrap());
    assert!(repo.get("acc-1").await.unwrap().is_none());

    env.cleanup().await;
}

#[tokio::test]
async fn mailbox_crud_sync_and_counts() {
    let env = TempEnv::new("mailboxes").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-1").await;
    let repo = MailboxRepo::new(env.pool.clone());

    assert_eq!(mailbox.account_id, account.id);
    assert_eq!(mailbox.uid_validity, Some(1));
    assert_eq!(
        repo.find_by_remote_key("acc-1", "INBOX")
            .await
            .unwrap()
            .unwrap()
            .id,
        mailbox.id
    );
    assert_eq!(repo.list_by_account("acc-1").await.unwrap().len(), 1);

    let mut updated = mailbox.clone();
    updated.name = "Входящие".into();
    updated.role = "inbox".into();
    updated.modseq = Some(17);
    assert!(repo.update(&updated).await.unwrap());
    assert_eq!(repo.get(mailbox.id).await.unwrap().unwrap(), updated);

    assert!(repo.update_counts(mailbox.id, 10, 3).await.unwrap());
    assert!(repo
        .update_sync_state(
            mailbox.id,
            Some(2),
            Some(100),
            Some(42),
            Some(55),
            Some(50),
            Some(1_700_000_500)
        )
        .await
        .unwrap());
    let reloaded = repo.get(mailbox.id).await.unwrap().unwrap();
    assert_eq!(reloaded.total_count, 10);
    assert_eq!(reloaded.unread_count, 3);
    assert_eq!(reloaded.uid_validity, Some(2));
    assert_eq!(reloaded.uid_next, Some(100));
    assert_eq!(reloaded.last_uid, Some(42));
    assert_eq!(reloaded.modseq, Some(55));
    assert_eq!(reloaded.flags_synced_modseq, Some(50));
    assert_eq!(reloaded.last_sync_at, Some(1_700_000_500));

    // Уникальность (account_id, remote_key).
    let duplicate = repo.create(&sample_mailbox("acc-1", "INBOX")).await;
    assert!(matches!(duplicate, Err(CoreError::Integrity(_))));

    // Висячая ссылка на аккаунт.
    let orphan = repo.create(&sample_mailbox("missing", "INBOX")).await;
    assert!(matches!(orphan, Err(CoreError::Integrity(_))));

    assert!(repo.delete(mailbox.id).await.unwrap());
    assert!(repo.get(mailbox.id).await.unwrap().is_none());
    env.cleanup().await;
}

#[tokio::test]
async fn message_crud_labels_bodies_attachments() {
    let env = TempEnv::new("messages").await;
    let (_, inbox) = seed_account_mailbox(&env.pool, "acc-1").await;
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let sent = mailboxes
        .create(&sample_mailbox("acc-1", "[Gmail]/Sent"))
        .await
        .unwrap();
    let messages = MessageRepo::new(env.pool.clone());

    let mut input = new_message("acc-1", "Отчёт", "Алиса", 10);
    input.has_attachments = true;
    let created = messages.create(&input).await.unwrap();
    assert_eq!(created.subject, "Отчёт");
    assert_eq!(messages.get(created.id).await.unwrap().unwrap(), created);
    assert_eq!(
        messages
            .list_by_account("acc-1", 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );

    // Метки: письмо может лежать в нескольких папках.
    messages
        .set_labels(created.id, &[inbox.id, sent.id])
        .await
        .unwrap();
    assert_eq!(
        messages.labels_for_message(created.id).await.unwrap(),
        vec![inbox.id, sent.id]
    );
    assert_eq!(
        messages
            .list_by_mailbox(inbox.id, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        messages
            .list_by_mailbox(sent.id, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(messages.remove_label(created.id, sent.id).await.unwrap());
    assert!(!messages.remove_label(created.id, sent.id).await.unwrap());
    assert_eq!(
        messages.labels_for_message(created.id).await.unwrap(),
        vec![inbox.id]
    );
    // Повторное добавление идемпотентно.
    messages.add_label(created.id, inbox.id).await.unwrap();
    messages.add_label(created.id, inbox.id).await.unwrap();
    assert_eq!(
        messages.labels_for_message(created.id).await.unwrap(),
        vec![inbox.id]
    );

    // Обновление метаданных.
    let mut updated = created.clone();
    updated.subject = "Новый отчёт".into();
    updated.flags = 4;
    assert!(messages.update(&updated).await.unwrap());
    assert_eq!(messages.get(created.id).await.unwrap().unwrap(), updated);

    // Тело письма.
    let body = messages
        .upsert_body(created.id, Some("<p>Привет</p>"), Some("Привет мир"))
        .await
        .unwrap();
    assert_eq!(body.text_plain.as_deref(), Some("Привет мир"));
    let body = messages
        .upsert_body(
            created.id,
            Some("<p>Обновлено</p>"),
            Some("Обновлённый текст"),
        )
        .await
        .unwrap();
    assert_eq!(body.html_safe.as_deref(), Some("<p>Обновлено</p>"));
    assert_eq!(
        messages
            .get_body(created.id)
            .await
            .unwrap()
            .unwrap()
            .text_plain
            .as_deref(),
        Some("Обновлённый текст")
    );

    // Вложения: замена набора.
    let attachment = NewAttachment {
        part_path: "1.2".into(),
        filename: "report.pdf".into(),
        mime: "application/pdf".into(),
        size: 2048,
        content_id: None,
        is_inline: false,
        blob_sha256: None,
    };
    let attachments = messages
        .replace_attachments(created.id, std::slice::from_ref(&attachment))
        .await
        .unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].filename, "report.pdf");
    assert_eq!(
        messages.attachments_for_message(created.id).await.unwrap(),
        attachments
    );
    let second = NewAttachment {
        part_path: "1.3".into(),
        filename: "inline.png".into(),
        mime: "image/png".into(),
        size: 512,
        content_id: Some("cid-1".into()),
        is_inline: true,
        blob_sha256: None,
    };
    let replaced = messages
        .replace_attachments(created.id, &[second])
        .await
        .unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].filename, "inline.png");
    assert!(replaced[0].is_inline);
    // Повторный разбор: замена вложений не плодит дубликаты, состояние
    // разбора (версия санитайзера и скрепка) обновляется одним вызовом.
    messages.set_parse_state(created.id, 3, true).await.unwrap();
    let after_reparse = messages.get(created.id).await.unwrap().unwrap();
    assert_eq!(after_reparse.sanitizer_version, 3);
    assert!(after_reparse.has_attachments);
    assert_eq!(
        messages
            .attachments_for_message(created.id)
            .await
            .unwrap()
            .len(),
        1
    );
    messages
        .set_parse_state(created.id, 3, false)
        .await
        .unwrap();
    assert!(
        !messages
            .get(created.id)
            .await
            .unwrap()
            .unwrap()
            .has_attachments
    );

    // Каскадное удаление.
    assert!(messages.delete(created.id).await.unwrap());
    assert!(!messages.delete(created.id).await.unwrap());
    assert!(messages.get(created.id).await.unwrap().is_none());
    assert!(messages
        .labels_for_message(created.id)
        .await
        .unwrap()
        .is_empty());
    assert!(messages.get_body(created.id).await.unwrap().is_none());
    assert!(messages
        .attachments_for_message(created.id)
        .await
        .unwrap()
        .is_empty());

    env.cleanup().await;
}

#[tokio::test]
async fn remote_ids_are_unique_per_account_and_protocol() {
    let env = TempEnv::new("unique").await;
    let (_, mailbox_a) = seed_account_mailbox(&env.pool, "acc-a").await;
    let (_, mailbox_b) = seed_account_mailbox(&env.pool, "acc-b").await;
    let messages = MessageRepo::new(env.pool.clone());

    let mut imap = new_message("acc-a", "A", "Alice", 7);
    imap.remote_uid = Some(7);
    imap.uid_validity = Some(1);
    messages
        .create_imap_with_blob(&imap, None, mailbox_a.id)
        .await
        .unwrap();

    // Тот же UID в другом аккаунте допустим.
    let mut other_account = imap.clone();
    other_account.account_id = "acc-b".into();
    messages
        .create_imap_with_blob(&other_account, None, mailbox_b.id)
        .await
        .unwrap();

    // В одной папке того же аккаунта UID и UIDVALIDITY должны быть уникальны.
    let duplicate = messages
        .create_imap_with_blob(&imap, None, mailbox_a.id)
        .await;
    assert!(matches!(duplicate, Err(CoreError::Integrity(_))));

    // Другой протокол (Gmail remote_id) хранится отдельно.
    let mut gmail = new_message("acc-a", "G", "Bob", 7);
    gmail.remote_uid = None;
    gmail.remote_id = Some("gmail-7".into());
    gmail.uid_validity = None;
    let gmail_created = messages.create(&gmail).await.unwrap();

    let mut gmail_dup = gmail.clone();
    gmail_dup.remote_uid = Some(99);
    let duplicate_gmail = messages.create(&gmail_dup).await;
    assert!(matches!(duplicate_gmail, Err(CoreError::Integrity(_))));

    // Письмо без удалённого идентификатора отклоняется CHECK-ограничением.
    let mut no_remote = new_message("acc-a", "X", "X", 1);
    no_remote.remote_uid = None;
    no_remote.remote_id = None;
    let rejected = messages.create(&no_remote).await;
    assert!(matches!(rejected, Err(CoreError::Integrity(_))));
    assert!(gmail_created.remote_uid.is_none());

    env.cleanup().await;
}

#[tokio::test]
async fn blob_metadata_crud() {
    let env = TempEnv::new("blobrepo").await;
    let repo = BlobRepo::new(env.pool.clone());
    let sha = "a".repeat(64);

    let blob = repo.upsert(&sha, 12, 100).await.unwrap();
    assert_eq!(blob.size, 12);
    assert_eq!(blob.state, "ok");
    assert!(blob.orphan_since.is_none());
    assert_eq!(repo.get(&sha).await.unwrap().unwrap(), blob);
    assert_eq!(repo.list_sha256().await.unwrap(), vec![sha.clone()]);

    assert_eq!(repo.mark_orphans(200).await.unwrap(), 1);
    let orphan = repo.get(&sha).await.unwrap().unwrap();
    assert_eq!(orphan.orphan_since, Some(200));

    // Повторная регистрация снимает пометку сироты.
    let again = repo.upsert(&sha, 12, 300).await.unwrap();
    assert!(again.orphan_since.is_none());
    assert_eq!(again.verified_at, Some(300));

    assert!(repo.mark_damaged(&sha, 400).await.unwrap());
    assert_eq!(repo.get(&sha).await.unwrap().unwrap().state, "damaged");
    assert!(repo.mark_verified(&sha, 500).await.unwrap());
    let verified = repo.get(&sha).await.unwrap().unwrap();
    assert_eq!(verified.state, "ok");
    assert_eq!(verified.verified_at, Some(500));

    env.cleanup().await;
}

#[tokio::test]
async fn message_with_unknown_blob_is_rejected_by_foreign_key() {
    let env = TempEnv::new("blobfk").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let messages = MessageRepo::new(env.pool.clone());
    let mut msg = new_message("acc-1", "С блобом", "Alice", 1);
    msg.blob_sha256 = Some("b".repeat(64));
    let result = messages.create(&msg).await;
    assert!(matches!(result, Err(CoreError::Integrity(_))));
    env.cleanup().await;
}

#[tokio::test]
async fn duplicate_message_insert_does_not_leave_search_row() {
    let env = TempEnv::new("rollback").await;
    let (_, mailbox) = seed_account_mailbox(&env.pool, "acc-1").await;
    let messages = MessageRepo::new(env.pool.clone());
    let msg = new_message("acc-1", "Уникальное слово", "Alice", 5);
    messages
        .create_imap_with_blob(&msg, None, mailbox.id)
        .await
        .unwrap();
    assert!(matches!(
        messages.create_imap_with_blob(&msg, None, mailbox.id).await,
        Err(CoreError::Integrity(_))
    ));

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message_search")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(
        count, 1,
        "транзакция должна была откатить вставку message_search"
    );
    env.cleanup().await;
}

fn sample_draft(id: &str, account_id: &str, updated_at: i64) -> Draft {
    Draft {
        id: id.to_string(),
        account_id: account_id.to_string(),
        message_id: format!("<{id}@example.com>"),
        to: vec![Address {
            name: Some("Получатель".into()),
            email: "to@example.com".into(),
        }],
        cc: vec![Address {
            name: None,
            email: "cc@example.com".into(),
        }],
        bcc: vec![Address {
            name: None,
            email: "bcc@example.com".into(),
        }],
        subject: "Тема черновика".into(),
        body: "Обычный текст".into(),
        body_html: Some("<p>HTML <b>текст</b></p>".into()),
        body_format: BodyFormat::Html,
        in_reply_to: None,
        references: Vec::new(),
        remote_uid: None,
        remote_uid_validity: None,
        remote_key: None,
        last_sync_at: None,
        sync_error: None,
        send_state: rustmail_core::domain::draft::DraftSendState::Active,
        content_revision: 0,
        copy_operation_id: None,
        copy_fingerprint: None,
        pending_operation_id: None,
        pending_fingerprint: None,
        append_phase: "none".into(),
        recovery_required: false,
        recovery_checked: false,
        delete_confirmed: false,
        delete_attempting: false,
        created_at: 1_700_000_000,
        updated_at,
    }
}

#[tokio::test]
async fn draft_repo_roundtrip_update_sync_and_delete() {
    let env = TempEnv::new("draft-repo").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    seed_account_mailbox(&env.pool, "acc-2").await;
    let repo = &env.pool;

    let first = sample_draft("d-1", "acc-1", 100);
    let mut second = sample_draft("d-2", "acc-1", 200);
    second.body_format = BodyFormat::Text;
    second.body_html = None;
    let other = sample_draft("d-3", "acc-2", 300);
    repo.upsert(&first).await.unwrap();
    repo.upsert(&second).await.unwrap();
    repo.upsert(&other).await.unwrap();

    // Все поля восстанавливаются, включая адреса, HTML и формат тела.
    let loaded = repo
        .get("d-1")
        .await
        .unwrap()
        .expect("черновик должен быть");
    assert_eq!(loaded.to, first.to);
    assert_eq!(loaded.cc, first.cc);
    assert_eq!(loaded.bcc, first.bcc);
    assert_eq!(loaded.subject, first.subject);
    assert_eq!(loaded.body, first.body);
    assert_eq!(loaded.body_html, first.body_html);
    assert_eq!(loaded.body_format, BodyFormat::Html);
    let plain = repo.get("d-2").await.unwrap().unwrap();
    assert_eq!(plain.body_format, BodyFormat::Text);
    assert_eq!(plain.body_html, None);

    // Несколько черновиков: список по аккаунту, свежие первыми, без чужих.
    let list = repo.list_by_account("acc-1").await.unwrap();
    assert_eq!(
        list.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        vec!["d-2", "d-1"]
    );
    assert_eq!(repo.list_by_account("acc-2").await.unwrap().len(), 1);

    // Синхронизация и ошибка синхронизации.
    repo.set_sync_error("d-1", Some("сервер недоступен"))
        .await
        .unwrap();
    assert_eq!(
        repo.get("d-1")
            .await
            .unwrap()
            .unwrap()
            .sync_error
            .as_deref(),
        Some("сервер недоступен")
    );
    repo.mark_synced("d-1", Some(42), Some(7), "Drafts")
        .await
        .unwrap();
    let synced = repo.get("d-1").await.unwrap().unwrap();
    assert_eq!(synced.remote_uid, Some(42));
    assert_eq!(synced.remote_uid_validity, Some(7));
    assert_eq!(synced.remote_key.as_deref(), Some("Drafts"));
    assert!(synced.last_sync_at.is_some());
    assert_eq!(
        synced.sync_error, None,
        "успешная синхронизация сбрасывает ошибку"
    );

    // Обновление содержимого сохраняет ID, Message-ID и серверные метаданные.
    let content = DraftContent {
        to: vec![Address {
            name: None,
            email: "new@example.com".into(),
        }],
        cc: vec![],
        bcc: vec![],
        subject: "Новая тема".into(),
        body: "Обновлённый текст".into(),
        body_html: Some("<p>Новый HTML</p>".into()),
        body_format: BodyFormat::Html,
        in_reply_to: None,
        references: Vec::new(),
    };
    repo.update_content("d-1", &content).await.unwrap();
    let updated = repo.get("d-1").await.unwrap().unwrap();
    assert_eq!(updated.subject, "Новая тема");
    assert_eq!(updated.body_html.as_deref(), Some("<p>Новый HTML</p>"));
    assert_eq!(updated.message_id, first.message_id);
    assert_eq!(updated.remote_uid, Some(42));
    assert_eq!(updated.created_at, first.created_at);
    assert!(matches!(
        repo.update_content("нет-такого", &content).await,
        Err(CoreError::NotFound(_))
    ));

    // Удаление: повторное — NotFound.
    repo.delete("d-1").await.unwrap();
    assert!(repo.get("d-1").await.unwrap().is_none());
    assert!(matches!(
        repo.delete("d-1").await,
        Err(CoreError::NotFound(_))
    ));
    env.cleanup().await;
}

#[tokio::test]
async fn draft_persists_after_database_reopen() {
    let env = TempEnv::new("draft-reopen").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let draft = sample_draft("d-restart", "acc-1", 123);
    env.pool.upsert(&draft).await.unwrap();
    env.pool.close().await;

    let reopened = rustmail_core::db::open_and_migrate(&env.dir.join("rustmail.db"))
        .await
        .expect("повторное открытие базы должно пройти");
    let loaded = reopened
        .get("d-restart")
        .await
        .unwrap()
        .expect("черновик должен пережить перезапуск");
    assert_eq!(loaded.subject, draft.subject);
    assert_eq!(loaded.body, draft.body);
    assert_eq!(loaded.body_html, draft.body_html);
    assert_eq!(loaded.to, draft.to);
    assert_eq!(reopened.list_by_account("acc-1").await.unwrap().len(), 1);
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[tokio::test]
async fn newsletter_metadata_roundtrip_and_filters() {
    use rustmail_core::adapters::newsletter::NewsletterMeta;
    use rustmail_core::adapters::sqlite::blocked::BlockedSenderRepo;

    let env = TempEnv::new("newsletters").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let messages = MessageRepo::new(env.pool.clone());

    let mut first = new_message("acc-1", "Дайджест 1", "Редакция", 1);
    first.from_addr = "news@lists.example.com".into();
    let first = messages.create(&first).await.unwrap();
    let mut second = new_message("acc-1", "Дайджест 2", "Редакция", 2);
    second.from_addr = "news@lists.example.com".into();
    let second = messages.create(&second).await.unwrap();
    let mut personal = new_message("acc-1", "Личное", "Редакция", 3);
    personal.from_addr = "news@lists.example.com".into();
    let personal = messages.create(&personal).await.unwrap();

    // По умолчанию письмо не считается рассылкой.
    assert!(!first.is_newsletter);
    assert_eq!(first.newsletter_version, 0);

    let meta = NewsletterMeta {
        is_newsletter: true,
        list_id: Some("digest.example.com".into()),
        list_name: Some("Example Digest".into()),
        unsubscribe_https: Some("https://lists.example.com/unsub".into()),
        unsubscribe_mailto: Some("mailto:unsub@lists.example.com".into()),
        one_click: true,
        list_archive: Some("https://lists.example.com/archive".into()),
    };
    messages
        .set_newsletter_meta(first.id, 1, &meta)
        .await
        .unwrap();
    messages
        .set_newsletter_meta(second.id, 1, &meta)
        .await
        .unwrap();

    let loaded = messages.get(first.id).await.unwrap().unwrap();
    assert_eq!(loaded.newsletter_meta(), meta);
    assert_eq!(loaded.newsletter_version, 1);

    // Фильтр по List-ID: только письма рассылки, обычное письмо того же
    // отправителя не попадает.
    assert_eq!(
        messages
            .count_by_newsletter("acc-1", Some("digest.example.com"), None)
            .await
            .unwrap(),
        2
    );
    let by_list = messages
        .list_by_newsletter("acc-1", Some("digest.example.com"), None, 50)
        .await
        .unwrap();
    assert_eq!(by_list.len(), 2);
    assert!(by_list.iter().all(|row| row.id != personal.id));

    // Fallback по адресу отправителя: все три письма этого адреса.
    assert_eq!(
        messages
            .count_by_newsletter("acc-1", None, Some("news@lists.example.com"))
            .await
            .unwrap(),
        3
    );
    let by_sender = messages
        .list_by_newsletter("acc-1", None, Some("news@lists.example.com"), 50)
        .await
        .unwrap();
    assert_eq!(by_sender.len(), 3);
    // Только метаданные писем рассылки, личное письмо остаётся обычным.
    let personal_loaded = messages.get(personal.id).await.unwrap().unwrap();
    assert!(!personal_loaded.newsletter_meta().is_newsletter);

    // Существующие категории/фильтры не затронуты: обычный список папки видит все.
    let inbox = MailboxRepo::new(env.pool.clone())
        .find_by_remote_key("acc-1", "INBOX")
        .await
        .unwrap()
        .unwrap();
    messages.set_labels(first.id, &[inbox.id]).await.unwrap();
    messages.set_labels(second.id, &[inbox.id]).await.unwrap();
    messages.set_labels(personal.id, &[inbox.id]).await.unwrap();
    let (page, _) = messages
        .list_page_filtered(
            inbox.id,
            rustmail_core::adapters::sqlite::messages::MessageSort::Newest,
            rustmail_core::adapters::sqlite::messages::MessageFilter::All,
            None,
            50,
        )
        .await
        .unwrap();
    assert_eq!(page.len(), 3);

    // Блокировка отправителя: локальное правило по точному адресу.
    let blocked = BlockedSenderRepo::new(env.pool.clone());
    blocked
        .block("acc-1", "News@Lists.Example.com", 100)
        .await
        .unwrap();
    blocked
        .block("acc-1", "news@lists.example.com", 200)
        .await
        .unwrap();
    assert!(blocked
        .is_blocked("acc-1", "news@lists.example.com")
        .await
        .unwrap());
    assert!(!blocked
        .is_blocked("acc-1", "other@lists.example.com")
        .await
        .unwrap());
    // Домен целиком не блокируется.
    assert!(!blocked
        .is_blocked("acc-1", "editor@lists.example.com")
        .await
        .unwrap());
    // Письма не удаляются.
    assert_eq!(
        messages
            .count_by_newsletter("acc-1", None, Some("news@lists.example.com"))
            .await
            .unwrap(),
        3
    );
    let list = blocked.list("acc-1").await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].email, "news@lists.example.com");
    assert!(blocked
        .unblock("acc-1", "news@lists.example.com")
        .await
        .unwrap());
    assert!(!blocked
        .unblock("acc-1", "news@lists.example.com")
        .await
        .unwrap());
    assert!(!blocked
        .is_blocked("acc-1", "news@lists.example.com")
        .await
        .unwrap());
    assert!(blocked.block("acc-1", "not-an-email", 1).await.is_err());
    assert!(blocked
        .block("acc-1", "a@b.com\r\nBcc: x@y.com", 1)
        .await
        .is_err());

    env.cleanup().await;
}

#[tokio::test]
async fn newsletter_sender_filter_matches_display_name_and_case() {
    use rustmail_core::adapters::sqlite::blocked::BlockedSenderRepo;

    let env = TempEnv::new("newsletter_sender").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let messages = MessageRepo::new(env.pool.clone());

    let mut first = new_message("acc-1", "Акция 1", "Blocked Sender", 1);
    first.from_addr = "blocked <blocked-sender@example.com>".into();
    let created = messages.create(&first).await.unwrap();
    let mut second = new_message("acc-1", "Акция 2", "Blocked Sender", 2);
    second.from_addr = "\"Blocked Sender, Inc.\" <blocked-sender@example.com>".into();
    messages.create(&second).await.unwrap();
    let mut other = new_message("acc-1", "Другое", "Other", 3);
    other.from_addr = "other@example.com".into();
    messages.create(&other).await.unwrap();

    // Чистый адрес находит письма с display name в from_addr, без учёта регистра.
    assert_eq!(
        messages
            .count_by_newsletter("acc-1", None, Some("blocked-sender@example.com"))
            .await
            .unwrap(),
        2
    );
    let found = messages
        .list_by_newsletter("acc-1", None, Some("blocked-sender@example.com"), 50)
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().any(|row| row.id == created.id));

    // Блокировка по нормализованному адресу срабатывает, по сырой строке — нет.
    let blocked = BlockedSenderRepo::new(env.pool.clone());
    assert!(blocked
        .block("acc-1", "blocked <blocked-sender@example.com>", 1)
        .await
        .is_err());
    blocked
        .block("acc-1", "blocked-sender@example.com", 1)
        .await
        .unwrap();
    assert!(blocked
        .is_blocked("acc-1", "blocked-sender@example.com")
        .await
        .unwrap());

    env.cleanup().await;
}

#[tokio::test]
async fn settings_roundtrip_and_defaults() {
    let env = TempEnv::new("settings").await;
    let repo = SettingsRepo::new(env.pool.clone());

    // Отсутствующие значения дают безопасные значения по умолчанию.
    let loaded = rustmail_core::services::settings::load(&repo)
        .await
        .unwrap();
    assert!(loaded.one_click_confirm);
    assert!(!loaded.auto_load_images);
    assert!(loaded.notify_new_mail);

    // Сохранение и повторное чтение: настройки переживают "перезапуск".
    let desired = rustmail_core::services::settings::AppSettings {
        one_click_confirm: false,
        auto_load_images: true,
        notify_new_mail: false,
    };
    rustmail_core::services::settings::save(&repo, &desired)
        .await
        .unwrap();
    let loaded = rustmail_core::services::settings::load(&repo)
        .await
        .unwrap();
    assert!(!loaded.one_click_confirm);
    assert!(loaded.auto_load_images);
    assert!(!loaded.notify_new_mail);

    // Повторная запись обновляет существующие ключи, а не дублирует их.
    rustmail_core::services::settings::save(&repo, &desired)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings WHERE key LIKE 'privacy.%'")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    env.cleanup().await;
}

#[tokio::test]
async fn settings_reopen_keeps_values() {
    let dir = std::env::temp_dir().join(format!(
        "rustmail-test-settings-reopen-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("rustmail.db");

    let desired = rustmail_core::services::settings::AppSettings {
        one_click_confirm: false,
        auto_load_images: true,
        notify_new_mail: false,
    };
    {
        let pool = rustmail_core::db::open_and_migrate(&db_path).await.unwrap();
        let repo = SettingsRepo::new(pool.clone());
        rustmail_core::services::settings::save(&repo, &desired)
            .await
            .unwrap();
        pool.close().await;
    }
    {
        let pool = rustmail_core::db::open_and_migrate(&db_path).await.unwrap();
        let repo = SettingsRepo::new(pool.clone());
        let loaded = rustmail_core::services::settings::load(&repo)
            .await
            .unwrap();
        assert!(!loaded.one_click_confirm);
        assert!(loaded.auto_load_images);
        assert!(!loaded.notify_new_mail);
        pool.close().await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn settings_delete_removes_only_requested_key() {
    let env = TempEnv::new("settings-delete").await;
    let repo = SettingsRepo::new(env.pool.clone());
    repo.set_many(&[("oauth.google.client_id", "abc.apps.googleusercontent.com")])
        .await
        .unwrap();
    repo.set_many(&[("privacy.auto_load_images", "true")])
        .await
        .unwrap();

    assert!(repo.delete("oauth.google.client_id").await.unwrap());
    assert_eq!(repo.get("oauth.google.client_id").await.unwrap(), None);
    assert_eq!(
        repo.get("privacy.auto_load_images")
            .await
            .unwrap()
            .as_deref(),
        Some("true")
    );
    env.cleanup().await;
}

#[tokio::test]
async fn settings_delete_missing_key_reports_false() {
    let env = TempEnv::new("settings-delete-missing").await;
    let repo = SettingsRepo::new(env.pool.clone());
    assert!(!repo.delete("oauth.google.client_id").await.unwrap());
    env.cleanup().await;
}

#[tokio::test]
async fn settings_delete_surfaces_storage_error() {
    let env = TempEnv::new("settings-delete-error").await;
    let repo = SettingsRepo::new(env.pool.clone());
    repo.set_many(&[("oauth.google.client_id", "abc.apps.googleusercontent.com")])
        .await
        .unwrap();
    env.pool.close().await;
    let err = repo.delete("oauth.google.client_id").await.unwrap_err();
    assert!(
        matches!(err, CoreError::Database(_) | CoreError::Storage(_)),
        "unexpected: {err:?}"
    );
    env.cleanup().await;
}
