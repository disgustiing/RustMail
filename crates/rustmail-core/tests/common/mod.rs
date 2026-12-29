//! Общие фикстуры интеграционных тестов хранилища.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rustmail_core::adapters::sqlite::{
    AccountRecord, MailboxRecord, MessageRecord, MessageRepo, NewMailbox, NewMessage,
};
use rustmail_core::db::{open_and_migrate, SqlitePool};

pub(crate) static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub struct TempEnv {
    pub dir: PathBuf,
    pub pool: SqlitePool,
}

impl TempEnv {
    pub async fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "rustmail-test-{label}-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pool = open_and_migrate(&dir.join("rustmail.db"))
            .await
            .expect("база должна мигрировать");
        Self { dir, pool }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.join("profile")
    }

    pub async fn cleanup(self) {
        self.pool.close().await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn sample_account(id: &str) -> AccountRecord {
    AccountRecord {
        id: id.to_string(),
        email: format!("{id}@example.com"),
        display_name: Some("Тест".to_string()),
        kind: "imap".to_string(),
        auth_kind: rustmail_core::domain::account::AuthKind::Password,
        username: id.to_string(),
        secret_ref: format!("rustmail:{id}"),
        imap_host: Some("imap.example.com".to_string()),
        imap_port: Some(993),
        imap_security: Some("tls".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some(465),
        smtp_security: Some("tls".to_string()),
        smtp_username: None,
        smtp_secret_ref: None,
        smtp_auth: None,
        gmail_history_id: None,
        gmail_history_synced_at: None,
        gmail_full_sync_at: None,
        server_saves_sent: None,
        sync_interval_s: 300,
        is_enabled: true,
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
        oauth_provider: None,
        oauth_subject: None,
        oauth_secret_ref: None,
        oauth_secret_version: None,
        oauth_status: rustmail_core::domain::account::OAuthStatus::Active,
    }
}

pub fn sample_mailbox(account_id: &str, key: &str) -> NewMailbox {
    NewMailbox {
        account_id: account_id.to_string(),
        remote_key: key.to_string(),
        name: key.to_string(),
        role: "custom".to_string(),
        delimiter: Some("/".to_string()),
        uid_validity: Some(1),
        uid_next: Some(2),
        last_uid: None,
        modseq: None,
        flags_synced_modseq: None,
        last_sync_at: None,
        total_count: 0,
        unread_count: 0,
    }
}

pub fn new_message(account_id: &str, subject: &str, from: &str, uid: i64) -> NewMessage {
    NewMessage {
        account_id: account_id.to_string(),
        remote_uid: Some(uid),
        remote_id: None,
        uid_validity: Some(1),
        rfc_message_id: Some(format!("<{uid}@example.com>")),
        thread_key: format!("thread-{uid}"),
        subject: subject.to_string(),
        from_addr: format!("[{{\"name\":\"{from}\",\"email\":\"sender@example.com\"}}]"),
        to_addr: "[{\"name\":\"Me\",\"email\":\"me@example.com\"}]".to_string(),
        cc_addr: "[]".to_string(),
        sent_at: 1_700_000_000 + uid,
        size: 100,
        flags: 0,
        has_attachments: false,
        has_remote_content: false,
        snippet: String::new(),
        blob_sha256: None,
        sanitizer_version: 0,
        newsletter: rustmail_core::adapters::newsletter::NewsletterMeta::default(),
        newsletter_version: 0,
        created_at: 1_700_000_000,
    }
}

#[allow(dead_code)]
pub fn message_uid(record: &MessageRecord) -> i64 {
    record.remote_uid.unwrap()
}

pub async fn seed_account_mailbox(pool: &SqlitePool, id: &str) -> (AccountRecord, MailboxRecord) {
    let accounts = rustmail_core::adapters::sqlite::AccountRepo::new(pool.clone());
    let account = accounts.create(&sample_account(id)).await.unwrap();
    let mailboxes = rustmail_core::adapters::sqlite::MailboxRepo::new(pool.clone());
    let mailbox = mailboxes
        .create(&sample_mailbox(id, "INBOX"))
        .await
        .unwrap();
    (account, mailbox)
}

#[allow(dead_code)]
pub async fn create_message(pool: &SqlitePool, account_id: &str, uid: i64) -> MessageRecord {
    let repo = MessageRepo::new(pool.clone());
    repo.create(&new_message(
        account_id,
        &format!("Тема {uid}"),
        "Алиса",
        uid,
    ))
    .await
    .unwrap()
}
