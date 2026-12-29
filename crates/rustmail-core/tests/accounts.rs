mod common;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use rustmail_core::adapters::build_mime;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::sqlite::BlobRepo;
use rustmail_core::adapters::sqlite::{
    AccountRecord, AccountRepo, DraftRepo, MailboxRepo, MessageRepo, NewMailbox,
};
use rustmail_core::adapters::MemorySecretStore;
use rustmail_core::domain::account::{AuthKind, GmailPermission, OAuthProvider, OAuthStatus};
use rustmail_core::domain::draft::{BodyFormat, DraftContent, DraftSendState};
use rustmail_core::domain::mailbox::MailboxRole;
use rustmail_core::domain::message::Address;
use rustmail_core::error::OAuthError;
use rustmail_core::ports::imap::{
    DeleteRequest, DraftCopyLocation, DraftCopyRequest, FetchFlagsRequest, FetchOutcome,
    FetchRequest, FetchedMessage, ImapAppend, ImapCredentials, ImapEndpoint, ImapFetch, ImapProbe,
    MoveRequest, RemoteFlags, RemoteMailbox, StoreFlagsRequest, StoreSeenRequest,
};
use rustmail_core::ports::mail::OutboundAttachment;
use rustmail_core::ports::mail::{
    DeliveryOutcome, MailTransport, OutboundEnvelope, SmtpConfig, SmtpCredentials,
};
use rustmail_core::ports::SecretStore;
use rustmail_core::services::accounts::{
    smtp_secret_ref, AccountAddInput, AccountService, SmtpSettingsInput,
};
use rustmail_core::services::draft_attachments::{
    DraftAttachmentService, IncomingAttachment, MAX_ATTACHMENTS_PER_DRAFT, MAX_ATTACHMENT_BYTES,
};
use rustmail_core::services::drafts::{DraftService, DraftSyncState};
use rustmail_core::services::mail_send::{
    refresh_after_send, MailSendService, OutgoingInput, SendReport, SentCopy,
};
use rustmail_core::services::oauth::token_manager::{oauth_secret_ref, TokenManager};
use rustmail_core::services::oauth::{
    flow::OAuthService, BoxFuture, OAuthBackend, TokenError, TokenFailure, TokenSet, UserIdentity,
};
use rustmail_core::services::sync::SyncService;
use rustmail_core::CoreError;

const PASSWORD: &str = "very-secret-password-123";

#[derive(Clone)]
struct FakeProbe {
    result: Arc<Mutex<Result<Vec<RemoteMailbox>, String>>>,
    calls: Arc<Mutex<Vec<(ImapEndpoint, ImapCredentials)>>>,
}

impl FakeProbe {
    fn returning(mailboxes: Vec<RemoteMailbox>) -> Self {
        Self {
            result: Arc::new(Mutex::new(Ok(mailboxes))),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn failing(message: &str) -> Self {
        Self {
            result: Arc::new(Mutex::new(Err(message.to_string()))),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn set_result(&self, mailboxes: Vec<RemoteMailbox>) {
        *self.result.lock().unwrap() = Ok(mailboxes);
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl ImapProbe for FakeProbe {
    async fn probe(
        &self,
        endpoint: &ImapEndpoint,
        credentials: &ImapCredentials,
    ) -> rustmail_core::CoreResult<Vec<RemoteMailbox>> {
        self.calls
            .lock()
            .unwrap()
            .push((endpoint.clone(), credentials.clone()));
        match self.result.lock().unwrap().clone() {
            Ok(mailboxes) => Ok(mailboxes),
            Err(message) => Err(CoreError::Authentication(message)),
        }
    }
}

fn remote(key: &str, name: &str, role: MailboxRole) -> RemoteMailbox {
    RemoteMailbox {
        remote_key: key.to_string(),
        name: name.to_string(),
        role,
        delimiter: Some("/".to_string()),
    }
}

fn sample_input() -> AccountAddInput {
    AccountAddInput {
        display_name: "Рабочая почта".into(),
        email: "user@example.com".into(),
        imap_host: "imap.example.com".into(),
        imap_port: 993,
        imap_security: "tls".into(),
        username: "user@example.com".into(),
        password: PASSWORD.into(),
    }
}

fn service(
    pool: &rustmail_core::db::SqlitePool,
    probe: &FakeProbe,
    secrets: &Arc<MemorySecretStore>,
) -> AccountService {
    AccountService::new(
        Arc::new(probe.clone()),
        secrets.clone(),
        AccountRepo::new(pool.clone()),
        MailboxRepo::new(pool.clone()),
    )
}

fn default_folders() -> Vec<RemoteMailbox> {
    vec![
        remote("INBOX", "INBOX", MailboxRole::Inbox),
        remote("Sent", "Sent", MailboxRole::Sent),
    ]
}

#[tokio::test]
async fn verify_does_not_persist_and_returns_folders() {
    let env = TempEnv::new("verify").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);
    let input = sample_input();

    let folders = svc.verify(&input).await.unwrap();
    assert_eq!(folders.len(), 2);
    assert_eq!(probe.call_count(), 1);
    let call = { probe.calls.lock().unwrap()[0].clone() };
    assert_eq!(call.0.host, "imap.example.com");
    assert_eq!(call.0.port, 993);
    assert_eq!(call.0.security.as_str(), "tls");
    assert_eq!(call.1.username, "user@example.com");
    assert_eq!(call.1.password, PASSWORD);
    // Ничего не сохранено.
    assert!(AccountRepo::new(env.pool.clone())
        .list()
        .await
        .unwrap()
        .is_empty());
    assert!(secrets.is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn add_account_stores_secret_and_folders_without_password_in_db() {
    let env = TempEnv::new("add").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);
    let input = sample_input();

    let view = svc.add_account(&input).await.unwrap();
    assert_eq!(view.email, "user@example.com");
    assert_eq!(view.display_name.as_deref(), Some("Рабочая почта"));
    assert_eq!(view.imap_security.as_str(), "tls");
    assert_eq!(view.auth_kind, AuthKind::Password);
    assert_eq!(view.mailboxes.len(), 2);
    assert_eq!(view.mailboxes[0].role, MailboxRole::Inbox);
    assert_eq!(view.mailboxes[1].role, MailboxRole::Sent);

    // Секрет лежит в SecretStore под ключом rustmail:<id>, а не в БД.
    let stored = secrets.get(&format!("rustmail:{}", view.id)).unwrap();
    assert_eq!(stored.as_deref(), Some(PASSWORD));

    let record = AccountRepo::new(env.pool.clone())
        .get(&view.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.secret_ref, format!("rustmail:{}", view.id));
    assert_eq!(record.kind, "imap");
    assert_eq!(record.auth_kind, AuthKind::Password);
    assert_eq!(record.imap_host.as_deref(), Some("imap.example.com"));
    assert_eq!(record.imap_port, Some(993));

    // Пароля нет ни в одной таблице в явном виде.
    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&env.pool)
    .await
    .unwrap();
    for (table,) in tables {
        if table == "message_search" || table.contains("fts") {
            continue;
        }
        let sql = format!("SELECT * FROM \"{table}\"");
        let rows: Vec<sqlx::sqlite::SqliteRow> = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&env.pool)
            .await
            .unwrap();
        for row in rows {
            use sqlx::{Column, Row, TypeInfo, ValueRef};
            for (idx, col) in row.columns().iter().enumerate() {
                if let Ok(value) = row.try_get_raw(idx) {
                    if !value.is_null() && value.type_info().name().contains("TEXT") {
                        let text: String = row.try_get(idx).unwrap_or_default();
                        assert!(
                            !text.contains(PASSWORD),
                            "пароль найден в таблице {table}, колонке {}",
                            col.name()
                        );
                    }
                }
            }
        }
    }

    let json = serde_json::to_string(&view).unwrap();
    assert!(!json.contains(PASSWORD));
    assert!(!json.contains("secret_ref"));
    env.cleanup().await;
}

#[tokio::test]
async fn account_view_resolves_custom_archive_name_without_special_use() {
    let env = TempEnv::new("archive-view").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(vec![
        remote("INBOX", "INBOX", MailboxRole::Inbox),
        remote("Archive", "Archive", MailboxRole::Custom),
        remote("Trash", "Trash", MailboxRole::Trash),
        remote("Junk", "Junk", MailboxRole::Custom),
    ]);
    let svc = service(&env.pool, &probe, &secrets);
    let view = svc.add_account(&sample_input()).await.unwrap();
    let archive = view.mailboxes.iter().find(|m| m.name == "Archive").unwrap();
    assert_eq!(archive.role, MailboxRole::Archive);
    assert_eq!(archive.remote_key, "Archive");
    for name in ["Trash", "Junk", "INBOX"] {
        let mailbox = view.mailboxes.iter().find(|m| m.name == name).unwrap();
        assert_ne!(mailbox.role, MailboxRole::Archive, "{name}");
    }
    env.cleanup().await;
}

#[tokio::test]
async fn add_account_rejects_invalid_configuration_without_network() {
    let env = TempEnv::new("invalid").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);

    let cases: Vec<(AccountAddInput, &str)> = vec![
        (
            AccountAddInput {
                email: "not-an-email".into(),
                ..sample_input()
            },
            "email",
        ),
        (
            AccountAddInput {
                imap_host: "http://imap.example.com".into(),
                ..sample_input()
            },
            "host",
        ),
        (
            AccountAddInput {
                imap_security: "plain".into(),
                ..sample_input()
            },
            "security",
        ),
        (
            AccountAddInput {
                username: "  ".into(),
                ..sample_input()
            },
            "username",
        ),
        (
            AccountAddInput {
                password: String::new(),
                ..sample_input()
            },
            "password",
        ),
    ];
    for (input, label) in cases {
        let err = svc.add_account(&input).await.unwrap_err();
        assert!(
            matches!(err, CoreError::Invalid(_)),
            "случай {label}: {err:?}"
        );
    }
    assert_eq!(probe.call_count(), 0);
    assert!(AccountRepo::new(env.pool.clone())
        .list()
        .await
        .unwrap()
        .is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn probe_failure_leaves_no_account_or_secret() {
    let env = TempEnv::new("probe-fail").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::failing("сервер отклонил имя пользователя или пароль");
    let svc = service(&env.pool, &probe, &secrets);

    let err = svc.add_account(&sample_input()).await.unwrap_err();
    assert!(matches!(err, CoreError::Authentication(_)));
    assert!(AccountRepo::new(env.pool.clone())
        .list()
        .await
        .unwrap()
        .is_empty());
    assert!(secrets.is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn duplicate_email_is_rejected_and_keeps_single_secret() {
    let env = TempEnv::new("duplicate").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);

    let first = svc.add_account(&sample_input()).await.unwrap();
    let second = svc
        .add_account(&AccountAddInput {
            email: "USER@example.com".into(),
            ..sample_input()
        })
        .await
        .unwrap_err();
    assert!(matches!(second, CoreError::Invalid(_)));
    assert_eq!(
        AccountRepo::new(env.pool.clone())
            .list()
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        secrets
            .get(&format!("rustmail:{}", first.id))
            .unwrap()
            .as_deref(),
        Some(PASSWORD)
    );
    env.cleanup().await;
}

#[tokio::test]
async fn failure_while_saving_folders_rolls_back_account_and_secret() {
    let env = TempEnv::new("rollback").await;
    let secrets = Arc::new(MemorySecretStore::new());
    // Два одинаковых remote_key: второй INSERT нарушит UNIQUE и запустит откат.
    let probe = FakeProbe::returning(vec![
        remote("INBOX", "INBOX", MailboxRole::Inbox),
        remote("INBOX", "INBOX", MailboxRole::Inbox),
    ]);
    let svc = service(&env.pool, &probe, &secrets);

    let err = svc.add_account(&sample_input()).await.unwrap_err();
    assert!(matches!(err, CoreError::Integrity(_)), "получено: {err:?}");
    assert!(AccountRepo::new(env.pool.clone())
        .list()
        .await
        .unwrap()
        .is_empty());
    let mailboxes: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM mailboxes")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(mailboxes.0, 0);
    // Секрет удалён вместе с откатом аккаунта.
    assert!(secrets.is_empty(), "секрет остался после отката");
    env.cleanup().await;
}

#[tokio::test]
async fn delete_account_removes_account_mailboxes_messages_and_secret() {
    let env = TempEnv::new("delete").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);

    let view = svc.add_account(&sample_input()).await.unwrap();
    create_message(&env.pool, &view.id, 1).await;
    let secret_key = format!("rustmail:{}", view.id);
    assert_eq!(secrets.get(&secret_key).unwrap().as_deref(), Some(PASSWORD));

    svc.delete_account(&view.id).await.unwrap();
    assert!(AccountRepo::new(env.pool.clone())
        .get(&view.id)
        .await
        .unwrap()
        .is_none());
    let mailboxes: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM mailboxes")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(mailboxes.0, 0);
    let messages: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM messages")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(messages.0, 0);
    assert_eq!(secrets.get(&secret_key).unwrap(), None);

    // Повторное удаление — понятная ошибка not_found.
    let err = svc.delete_account(&view.id).await.unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)));
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_mailboxes_updates_without_duplicates() {
    let env = TempEnv::new("refresh").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(vec![remote("INBOX", "INBOX", MailboxRole::Inbox)]);
    let svc = service(&env.pool, &probe, &secrets);

    let view = svc.add_account(&sample_input()).await.unwrap();
    assert_eq!(view.mailboxes.len(), 1);

    probe.set_result(vec![
        remote("INBOX", "Входящие", MailboxRole::Inbox),
        remote(
            "&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-",
            "Отправленные",
            MailboxRole::Sent,
        ),
    ]);
    let updated = svc.refresh_mailboxes(&view.id).await.unwrap();
    assert_eq!(updated.mailboxes.len(), 2);
    assert_eq!(updated.mailboxes[0].name, "Входящие");
    assert_eq!(updated.mailboxes[1].role, MailboxRole::Sent);

    // Повторное обновление с теми же папками не создаёт дубликатов.
    let again = svc.refresh_mailboxes(&view.id).await.unwrap();
    assert_eq!(again.mailboxes.len(), 2);
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM mailboxes WHERE account_id = ?")
        .bind(&view.id)
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(count.0, 2);
    env.cleanup().await;
}

#[tokio::test]
async fn secret_store_roundtrip_and_delete() {
    let store = MemorySecretStore::new();
    assert_eq!(store.get("rustmail:x").unwrap(), None);
    store.set("rustmail:x", "secret").unwrap();
    assert_eq!(store.get("rustmail:x").unwrap().as_deref(), Some("secret"));
    store.set("rustmail:x", "new-secret").unwrap();
    assert_eq!(
        store.get("rustmail:x").unwrap().as_deref(),
        Some("new-secret")
    );
    store.delete("rustmail:x").unwrap();
    assert_eq!(store.get("rustmail:x").unwrap(), None);
    // Повторное удаление безопасно.
    store.delete("rustmail:x").unwrap();
}

#[tokio::test]
async fn password_never_appears_in_logs_or_error_strings() {
    use std::io::Write;
    use std::sync::Mutex as StdMutex;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone)]
    struct Buf(Arc<StdMutex<Vec<u8>>>);
    impl<'a> MakeWriter<'a> for Buf {
        type Writer = BufWriter;
        fn make_writer(&'a self) -> Self::Writer {
            BufWriter(self.0.clone())
        }
    }
    struct BufWriter(Arc<StdMutex<Vec<u8>>>);
    impl Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let buffer = Arc::new(StdMutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(Buf(buffer.clone()))
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let env = TempEnv::new("logs").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let input = sample_input();
    tracing::info!(?input, "входные данные формы");

    // Успешный путь.
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);
    let view = svc.add_account(&input).await.unwrap();
    tracing::info!(?view, "аккаунт добавлен");

    // Ошибочный путь авторизации.
    let failing = FakeProbe::failing("сервер отклонил имя пользователя или пароль");
    let svc2 = service(&env.pool, &failing, &secrets);
    let err = svc2.add_account(&sample_input()).await.unwrap_err();
    tracing::warn!(error = %err, "ошибка добавления");
    assert!(!err.to_string().contains(PASSWORD));
    assert!(!format!("{err:?}").contains(PASSWORD));

    let logged = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
    assert!(!logged.is_empty(), "лог должен быть записан");
    assert!(!logged.contains(PASSWORD), "пароль утёк в лог: {logged}");
    assert!(!logged.contains("very-secret"));
    let _ = view;
    env.cleanup().await;
}

type TransportCalls = Vec<(SmtpConfig, OutboundEnvelope, Vec<u8>)>;
type AppendCalls = Vec<(String, Vec<u8>)>;

#[derive(Clone)]
struct FakeTransport {
    outcome: Arc<Mutex<Result<DeliveryOutcome, String>>>,
    calls: Arc<Mutex<TransportCalls>>,
}

impl FakeTransport {
    fn delivered() -> Self {
        Self::new(Ok(DeliveryOutcome::Delivered))
    }

    fn indeterminate() -> Self {
        Self::new(Ok(DeliveryOutcome::Indeterminate {
            detail: "соединение прервано после начала передачи".into(),
        }))
    }

    fn new(outcome: Result<DeliveryOutcome, String>) -> Self {
        Self {
            outcome: Arc::new(Mutex::new(outcome)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn last_call(&self) -> (SmtpConfig, OutboundEnvelope, Vec<u8>) {
        self.calls.lock().unwrap().last().cloned().unwrap()
    }
}

#[async_trait]
impl MailTransport for FakeTransport {
    async fn send(
        &self,
        config: &SmtpConfig,
        _credentials: &SmtpCredentials,
        envelope: &OutboundEnvelope,
        raw: &[u8],
    ) -> rustmail_core::CoreResult<DeliveryOutcome> {
        self.calls
            .lock()
            .unwrap()
            .push((config.clone(), envelope.clone(), raw.to_vec()));
        match self.outcome.lock().unwrap().clone() {
            Ok(outcome) => Ok(outcome),
            Err(message) => Err(CoreError::Connection(message)),
        }
    }

    async fn verify(
        &self,
        _config: &SmtpConfig,
        _credentials: &SmtpCredentials,
    ) -> rustmail_core::CoreResult<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct FakeAppend {
    result: Arc<Mutex<Result<(), String>>>,
    calls: Arc<Mutex<AppendCalls>>,
}

impl FakeAppend {
    fn ok() -> Self {
        Self::new(Ok(()))
    }

    fn failing(message: &str) -> Self {
        Self::new(Err(message.to_string()))
    }

    fn new(result: Result<(), String>) -> Self {
        Self {
            result: Arc::new(Mutex::new(result)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl ImapAppend for FakeAppend {
    async fn append(
        &self,
        _endpoint: &ImapEndpoint,
        _credentials: &ImapCredentials,
        remote_key: &str,
        _flags: &str,
        raw: &[u8],
    ) -> rustmail_core::CoreResult<Option<u32>> {
        self.calls
            .lock()
            .unwrap()
            .push((remote_key.to_string(), raw.to_vec()));
        match self.result.lock().unwrap().clone() {
            Ok(()) => Ok(Some(1)),
            Err(message) => Err(CoreError::Connection(message)),
        }
    }
}

async fn add_account_without_smtp(env: &TempEnv, secrets: &Arc<MemorySecretStore>) -> String {
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, secrets);
    svc.add_account(&sample_input()).await.unwrap().id
}

async fn add_account_with_smtp(env: &TempEnv, secrets: &Arc<MemorySecretStore>) -> String {
    let id = add_account_without_smtp(env, secrets).await;
    let svc = service(&env.pool, &FakeProbe::returning(default_folders()), secrets);
    svc.set_smtp_settings(
        &id,
        &SmtpSettingsInput {
            host: "smtp.example.com".into(),
            port: 465,
            security: "tls".into(),
            username: "user@example.com".into(),
            password: "smtp-fake-password".into(),
        },
    )
    .await
    .unwrap();
    id
}

fn mail_input(account_id: &str) -> OutgoingInput {
    OutgoingInput {
        account_id: account_id.to_string(),
        from_email: "user@example.com".into(),
        from_name: Some("Отправитель".into()),
        to: vec!["recipient@example.com".into()],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Тема письма".into(),
        text: Some("Текст письма".into()),
        html: None,
        attachments: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        reply_to_message_id: None,
        forward_message_id: None,
    }
}

fn mail_service(
    env: &TempEnv,
    secrets: &Arc<MemorySecretStore>,
    transport: &FakeTransport,
    append: &FakeAppend,
) -> MailSendService {
    MailSendService {
        transport: Arc::new(transport.clone()),
        secrets: secrets.clone(),
        accounts: AccountRepo::new(env.pool.clone()),
        mailboxes: MailboxRepo::new(env.pool.clone()),
        append: Arc::new(append.clone()),
    }
}

#[tokio::test]
async fn mail_send_validation_rejects_bad_addresses_and_empty_recipients() {
    let env = TempEnv::new("mail-validate").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    for field in ["to", "cc", "bcc"] {
        let mut input = mail_input(&account_id);
        let bad = "not-an-address\r\nBcc: evil@example.com".to_string();
        match field {
            "to" => input.to = vec![bad],
            "cc" => input.cc = vec![bad],
            _ => input.bcc = vec![bad],
        }
        let err = svc.validate(&input).await.unwrap_err();
        assert!(
            matches!(err, CoreError::Invalid(_)),
            "{field}: получено {err:?}"
        );
    }

    let mut empty = mail_input(&account_id);
    empty.to.clear();
    empty.cc.clear();
    empty.bcc.clear();
    let err = svc.validate(&empty).await.unwrap_err();
    assert!(
        err.to_string().contains("не указан ни один получатель"),
        "получено: {err}"
    );

    let mut bad_subject = mail_input(&account_id);
    bad_subject.subject = "Тема\r\nBcc: evil@example.com".into();
    assert!(matches!(
        svc.validate(&bad_subject).await.unwrap_err(),
        CoreError::Invalid(_)
    ));

    assert_eq!(transport.call_count(), 0);
    assert_eq!(append.call_count(), 0);
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_builds_multipart_sanitized_html_unicode_subject_without_bcc_header() {
    let env = TempEnv::new("mail-mime").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    let mut input = mail_input(&account_id);
    input.subject = "Привет, мир".into();
    input.cc = vec!["copy@example.com".into()];
    input.bcc = vec!["hidden@example.com".into()];
    input.html = Some("<p>Привет</p><script>alert(1)</script>".into());

    let mail = svc.validate(&input).await.unwrap();
    let (raw, envelope) = build_mime(&mail).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let lower = text.to_ascii_lowercase();

    assert!(lower.contains("multipart/alternative"));
    assert!(lower.contains("text/plain"));
    assert!(lower.contains("text/html"));
    assert!(text.contains("Subject:"));
    assert!(
        lower.contains("=?utf-8"),
        "тема должна быть закодирована по RFC 2047: {text}"
    );
    assert!(!text.contains("Привет, мир"), "сырая тема не в заголовке");
    assert!(
        !lower.contains("<script"),
        "HTML должен быть очищен: {text}"
    );
    assert!(!text.contains("hidden@example.com"));
    assert!(!lower.contains("\r\nbcc:"));

    assert!(envelope
        .recipients
        .contains(&"recipient@example.com".into()));
    assert!(envelope.recipients.contains(&"copy@example.com".into()));
    assert!(envelope.recipients.contains(&"hidden@example.com".into()));

    let report = svc.send(&input).await.unwrap();
    assert!(matches!(report, SendReport::Sent { .. }));
    let (_, sent_envelope, sent_raw) = transport.last_call();
    assert!(sent_envelope
        .recipients
        .contains(&"hidden@example.com".into()));
    assert!(!String::from_utf8_lossy(&sent_raw)
        .to_ascii_lowercase()
        .contains("\r\nbcc:"));
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_preserves_semantic_html_blocks_and_cyrillic() {
    let env = TempEnv::new("mail-semantic-html").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);
    let mut input = mail_input(&account_id);
    input.text = None;
    input.html = Some(
        "<h1>Заголовок</h1><h2>Подзаголовок</h2><h3>Третий уровень</h3><p>Абзац &amp; текст <b>жирный</b> <i>курсив</i></p><ul><li>Один</li></ul><ol><li>Два</li></ol>".into(),
    );

    let validated = svc.validate(&input).await.unwrap();
    let (raw, _) = build_mime(&validated).unwrap();
    let parsed = rustmail_core::adapters::mime::parse_message(&raw).unwrap();
    let html = parsed.html_safe.unwrap();
    assert!(html.contains("<h1>Заголовок</h1>"));
    assert!(html.contains("<h2>Подзаголовок</h2>"));
    assert!(html.contains("<h3>Третий уровень</h3>"));
    assert!(html.contains("<p>Абзац &amp; текст"));
    assert!(html.contains("<b>жирный</b>"));
    assert!(html.contains("<i>курсив</i>"));
    assert!(html.contains("<ul><li>Один</li></ul>"));
    assert!(html.contains("<ol><li>Два</li></ol>"));
    assert!(parsed.text_plain.contains("Заголовок"));
    assert!(parsed.text_plain.contains("Абзац"));
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_without_smtp_settings_or_secret_is_rejected() {
    let env = TempEnv::new("mail-no-smtp").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_without_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    let err = svc.send(&mail_input(&account_id)).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("SMTP-настройки аккаунта не заданы"),
        "получено: {err}"
    );
    assert_eq!(transport.call_count(), 0);

    // Настройки есть, но отдельного SMTP-секрета нет.
    let mut record = AccountRepo::new(env.pool.clone())
        .get(&account_id)
        .await
        .unwrap()
        .unwrap();
    record.smtp_host = Some("smtp.example.com".into());
    record.smtp_port = Some(465);
    record.smtp_security = Some("tls".into());
    record.smtp_username = Some("user@example.com".into());
    record.smtp_secret_ref = Some(smtp_secret_ref(&account_id));
    record.smtp_auth = Some("password".into());
    AccountRepo::new(env.pool.clone())
        .update(&record)
        .await
        .unwrap();
    assert!(secrets
        .get(&smtp_secret_ref(&account_id))
        .unwrap()
        .is_none());

    let err = svc.send(&mail_input(&account_id)).await.unwrap_err();
    assert!(
        err.to_string().contains("пароль SMTP не задан"),
        "получено: {err}"
    );
    assert_eq!(transport.call_count(), 0);
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_indeterminate_is_reported_without_resend_or_sent_copy() {
    let env = TempEnv::new("mail-indeterminate").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::indeterminate();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);
    let draft_svc = draft_service(
        &env,
        &secrets,
        &DraftAppendFake::ok(),
        &DeleteSpy::default(),
    );
    let draft = draft_svc
        .save(
            &account_id,
            None,
            draft_content("Черновик до отправки", false),
        )
        .await
        .unwrap();
    let (attachments, _) = attachment_service_for(&env);
    let attachment = attachments
        .add(&draft.id, incoming("note.txt", b"draft data"))
        .await
        .unwrap();

    let report = svc.send(&mail_input(&account_id)).await.unwrap();
    match report {
        SendReport::Indeterminate { detail, .. } => {
            assert!(detail.contains("соединение прервано"));
        }
        other => panic!("ожидался Indeterminate, получено: {other:?}"),
    }
    assert_eq!(
        transport.call_count(),
        1,
        "повторной отправки быть не должно"
    );
    assert_eq!(
        append.call_count(),
        0,
        "копия не сохраняется при неопределённом итоге"
    );
    assert_eq!(
        draft_svc.get(&draft.id).await.unwrap().subject,
        "Черновик до отправки"
    );
    assert_eq!(attachments.list(&draft.id).await.unwrap(), vec![attachment]);
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_stays_sent_when_sent_copy_append_fails_without_resend() {
    let env = TempEnv::new("mail-append-fail").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::failing("IMAP APPEND недоступен");
    let svc = mail_service(&env, &secrets, &transport, &append);

    let report = svc.send(&mail_input(&account_id)).await.unwrap();
    match report {
        SendReport::Sent { copy, .. } => match copy {
            SentCopy::Failed { reason } => assert!(reason.contains("IMAP APPEND недоступен")),
            other => panic!("ожидался Failed, получено: {other:?}"),
        },
        other => panic!("ожидался Sent, получено: {other:?}"),
    }
    assert_eq!(
        transport.call_count(),
        1,
        "повторной отправки быть не должно"
    );
    assert_eq!(append.call_count(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_saves_sent_copy_via_imap_append() {
    let env = TempEnv::new("mail-append-ok").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    let report = svc.send(&mail_input(&account_id)).await.unwrap();
    match report {
        SendReport::Sent { copy, .. } => assert_eq!(copy, SentCopy::Saved),
        other => panic!("ожидался Sent, получено: {other:?}"),
    }
    assert_eq!(transport.call_count(), 1);
    let (call_count, payload) = {
        let calls = append.calls.lock().unwrap();
        (calls.len(), calls[0].clone())
    };
    assert_eq!(call_count, 1);
    assert_eq!(payload.0, "Sent");
    assert!(!payload.1.is_empty());
    env.cleanup().await;
}

#[derive(Clone)]
struct RefreshFetcher {
    outcomes: Arc<Mutex<std::collections::HashMap<String, FetchOutcome>>>,
}

impl RefreshFetcher {
    fn with_sent(uid: u32) -> Self {
        let mut outcomes = std::collections::HashMap::new();
        outcomes.insert(
            "Sent".to_string(),
            FetchOutcome {
                uid_validity: 1,
                uid_next: uid + 1,
                messages: vec![FetchedMessage {
                    uid,
                    flags: vec!["seen".into()],
                    raw: raw_test_message(uid),
                }],
                skipped: 0,
                failures: Vec::new(),
            },
        );
        Self {
            outcomes: Arc::new(Mutex::new(outcomes)),
        }
    }
}

fn raw_test_message(uid: u32) -> Vec<u8> {
    format!(
        "From: user@example.com\r\nTo: recipient@example.com\r\nSubject: Sent {uid}\r\nMessage-ID: <{uid}@example.com>\r\nDate: Thu, 18 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody {uid}\r\n"
    )
    .into_bytes()
}

#[async_trait]
impl ImapFetch for RefreshFetcher {
    async fn fetch_since(&self, request: FetchRequest) -> rustmail_core::CoreResult<FetchOutcome> {
        let mut outcome = self
            .outcomes
            .lock()
            .unwrap()
            .get(&request.mailbox_remote_key)
            .cloned()
            .unwrap_or(FetchOutcome {
                uid_validity: 1,
                uid_next: 1,
                messages: Vec::new(),
                skipped: 0,
                failures: Vec::new(),
            });
        outcome.messages.retain(|message| match request.last_uid {
            Some(last) => message.uid > last,
            None => true,
        });
        Ok(outcome)
    }

    async fn mark_seen(&self, _request: StoreSeenRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn mark_seen_many(&self, _request: StoreFlagsRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn move_messages(&self, _request: MoveRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn delete_messages(&self, _request: DeleteRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn fetch_flags(
        &self,
        _request: FetchFlagsRequest,
    ) -> rustmail_core::CoreResult<Vec<RemoteFlags>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn mail_send_refresh_makes_sent_copy_visible_immediately_without_duplicates() {
    let env = TempEnv::new("mail-refresh-sent").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let sender = mail_service(&env, &secrets, &transport, &append);

    let report = sender.send(&mail_input(&account_id)).await.unwrap();
    assert!(matches!(
        report,
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        }
    ));
    assert_eq!(transport.call_count(), 1);
    assert_eq!(append.call_count(), 1);

    // Сервер вернул добавленную в Sent копию при инкрементальном FETCH.
    let probe = FakeProbe::returning(default_folders());
    let fetcher = RefreshFetcher::with_sent(1);
    let sync = SyncService::new(
        Arc::new(probe),
        Arc::new(fetcher),
        secrets.clone(),
        BlobStore::open(env.data_dir()).unwrap(),
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        MessageRepo::new(env.pool.clone()),
    );

    let summary = refresh_after_send(&sync, &account_id, &report, |_| {})
        .await
        .expect("обновление должно быть запущено для подтверждённого APPEND")
        .expect("обновление должно пройти");
    assert_eq!(summary.folders_total, 2);
    assert_eq!(summary.stored, 1);

    let mailboxes = MailboxRepo::new(env.pool.clone());
    let sent = mailboxes
        .find_by_role(&account_id, "sent")
        .await
        .unwrap()
        .expect("папка Sent должна существовать");
    let messages = MessageRepo::new(env.pool.clone());
    let list = messages.list_by_mailbox(sent.id, 10, 0).await.unwrap();
    assert_eq!(
        list.len(),
        1,
        "письмо должно быть видно в открытой папке Sent"
    );
    assert_eq!(list[0].remote_uid, Some(1));
    let sent_after = mailboxes.get(sent.id).await.unwrap().unwrap();
    assert_eq!(sent_after.total_count, 1);
    assert_eq!(sent_after.unread_count, 0);

    // Повторное получение того же UID (как после потери курсора) не создаёт
    // дубликатов и не повторяет отправку.
    mailboxes
        .update_sync_state(sent.id, Some(1), Some(2), None, None, None, None)
        .await
        .unwrap();
    let second = refresh_after_send(&sync, &account_id, &report, |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.stored, 0);
    let duplicates: usize = second
        .results
        .iter()
        .filter_map(|result| result.summary.as_ref())
        .map(|summary| summary.duplicates)
        .sum();
    assert_eq!(duplicates, 1);
    assert_eq!(
        messages
            .list_by_mailbox(sent.id, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(transport.call_count(), 1);
    assert_eq!(append.call_count(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn refresh_after_send_error_keeps_sent_report_without_resend() {
    let env = TempEnv::new("mail-refresh-error").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let sender = mail_service(&env, &secrets, &transport, &append);

    let report = sender.send(&mail_input(&account_id)).await.unwrap();
    assert!(matches!(
        report,
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        }
    ));

    let sync = SyncService::new(
        Arc::new(FakeProbe::failing("IMAP недоступен")),
        Arc::new(RefreshFetcher::with_sent(1)),
        secrets.clone(),
        BlobStore::open(env.data_dir()).unwrap(),
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        MessageRepo::new(env.pool.clone()),
    );
    let outcome = refresh_after_send(&sync, &account_id, &report, |_| {})
        .await
        .expect("попытка обновления должна быть зафиксирована");
    assert!(outcome.is_err(), "ошибка обновления должна быть возвращена");
    assert!(matches!(
        &report,
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        }
    ));
    assert_eq!(transport.call_count(), 1, "SMTP не повторяется");
    assert_eq!(append.call_count(), 1, "APPEND не повторяется");

    // Без подтверждённой копии локальное обновление не запускается.
    let failed_report = SendReport::Sent {
        message_id: "id".into(),
        copy: SentCopy::Failed {
            reason: "APPEND отклонён".into(),
        },
    };
    assert!(
        refresh_after_send(&sync, &account_id, &failed_report, |_| {})
            .await
            .is_none()
    );

    env.cleanup().await;
}

// --- Этап 6.4: черновики ---

type DraftAppendCalls = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;
type DeletedCalls = Arc<Mutex<Vec<(String, Vec<u32>)>>>;
type CheckedVersions = Arc<Mutex<Vec<(Option<u32>, Option<u32>, u32)>>>;

#[derive(Clone)]
struct DraftAppendFake {
    calls: DraftAppendCalls,
    next_uid: Arc<Mutex<u32>>,
    failure: Option<String>,
    returns_uid: bool,
    pause: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

impl DraftAppendFake {
    fn ok() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            next_uid: Arc::new(Mutex::new(10)),
            failure: None,
            returns_uid: true,
            pause: None,
        }
    }

    /// Сервер принял APPEND, но UID не сообщил (некоторые серверы так делают).
    fn ok_without_uid() -> Self {
        Self {
            returns_uid: false,
            ..Self::ok()
        }
    }

    fn failing(message: &str) -> Self {
        Self {
            failure: Some(message.to_string()),
            ..Self::ok()
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl ImapAppend for DraftAppendFake {
    async fn append(
        &self,
        _endpoint: &ImapEndpoint,
        _credentials: &ImapCredentials,
        remote_key: &str,
        flags: &str,
        raw: &[u8],
    ) -> rustmail_core::CoreResult<Option<u32>> {
        if let Some(message) = &self.failure {
            return Err(CoreError::Connection(message.clone()));
        }
        self.calls
            .lock()
            .unwrap()
            .push((remote_key.to_string(), flags.to_string(), raw.to_vec()));
        if let Some((started, release)) = &self.pause {
            started.notify_one();
            release.notified().await;
        }
        let mut uid = self.next_uid.lock().unwrap();
        let current = *uid;
        *uid += 1;
        Ok(self.returns_uid.then_some(current))
    }
}

#[derive(Clone, Default)]
struct DeleteSpy {
    deleted: DeletedCalls,
    checked_versions: CheckedVersions,
    fail: bool,
    invisible: bool,
    pause_delete: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    copies: Option<DraftAppendCalls>,
    uid_validity: Option<u32>,
}

#[async_trait]
impl ImapFetch for DeleteSpy {
    async fn locate_draft_copy(
        &self,
        request: DraftCopyRequest,
    ) -> rustmail_core::CoreResult<Option<DraftCopyLocation>> {
        let matches = self.matching_copies(&request);
        if matches.len() > 1 {
            return Err(CoreError::Protocol("несколько копий черновика".into()));
        }
        Ok(matches.first().copied().map(|uid| DraftCopyLocation {
            uid,
            uid_validity: self.uid_validity.unwrap_or(1),
        }))
    }

    async fn delete_draft_copy(
        &self,
        request: DraftCopyRequest,
    ) -> rustmail_core::CoreResult<bool> {
        if let Some((started, release)) = &self.pause_delete {
            started.notify_one();
            release.notified().await;
        }
        self.checked_versions.lock().unwrap().push((
            request.known_uid,
            request.known_uid_validity,
            self.uid_validity.unwrap_or(1),
        ));
        if self.fail {
            return Err(CoreError::Connection("DELETE недоступен".into()));
        }
        let matches = self.matching_copies(&request);
        if matches.len() > 1 {
            return Err(CoreError::Protocol("несколько копий черновика".into()));
        }
        let Some(uid) = matches.first().copied() else {
            return Ok(false);
        };
        if !request.allow_search_fallback
            && (request.known_uid != Some(uid)
                || request.known_uid_validity != Some(self.uid_validity.unwrap_or(1)))
        {
            return Err(CoreError::Protocol("UIDVALIDITY изменился".into()));
        }
        self.deleted
            .lock()
            .unwrap()
            .push((request.mailbox_remote_key, vec![uid]));
        Ok(true)
    }
    async fn fetch_since(&self, _request: FetchRequest) -> rustmail_core::CoreResult<FetchOutcome> {
        Ok(FetchOutcome {
            uid_validity: 1,
            uid_next: 1,
            messages: Vec::new(),
            skipped: 0,
            failures: Vec::new(),
        })
    }

    async fn mark_seen(&self, _request: StoreSeenRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn mark_seen_many(&self, _request: StoreFlagsRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn move_messages(&self, _request: MoveRequest) -> rustmail_core::CoreResult<()> {
        Ok(())
    }

    async fn delete_messages(&self, request: DeleteRequest) -> rustmail_core::CoreResult<()> {
        if self.fail {
            return Err(CoreError::Connection("DELETE недоступен".into()));
        }
        self.deleted
            .lock()
            .unwrap()
            .push((request.mailbox_remote_key, request.uids));
        Ok(())
    }
}

impl DeleteSpy {
    fn matching_copies(&self, request: &DraftCopyRequest) -> Vec<u32> {
        if self.invisible {
            return Vec::new();
        }
        let Some(copies) = &self.copies else {
            return Vec::new();
        };
        let deleted = self.deleted.lock().unwrap();
        copies
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .filter(|(index, (mailbox, _, raw))| {
                let uid = *index as u32 + 10;
                mailbox == &request.mailbox_remote_key
                    && raw
                        .windows(request.message_id.len())
                        .any(|part| part == request.message_id.as_bytes())
                    && request.operation_id.as_ref().is_none_or(|operation_id| {
                        raw.windows(operation_id.len())
                            .any(|part| part == operation_id.as_bytes())
                    })
                    && request
                        .content_fingerprint
                        .as_ref()
                        .is_none_or(|fingerprint| {
                            raw.windows(fingerprint.len())
                                .any(|part| part == fingerprint.as_bytes())
                        })
                    && !deleted
                        .iter()
                        .any(|(key, uids)| key == mailbox && uids.contains(&uid))
            })
            .map(|(index, _)| index as u32 + 10)
            .collect()
    }
}

fn draft_service(
    env: &TempEnv,
    secrets: &Arc<MemorySecretStore>,
    append: &DraftAppendFake,
    delete: &DeleteSpy,
) -> DraftService {
    let drafts: Arc<dyn DraftRepo> = Arc::new(env.pool.clone());
    DraftService::new(
        drafts,
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        secrets.clone(),
        Arc::new(append.clone()),
        Arc::new(DeleteSpy {
            copies: Some(append.calls.clone()),
            uid_validity: delete.uid_validity.or(Some(1)),
            ..delete.clone()
        }),
    )
}

#[tokio::test]
async fn interrupted_append_recovers_unique_operation_without_second_append() {
    let env = TempEnv::new("draft-recovery-unique").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut append = DraftAppendFake::ok();
    append.pause = Some((started.clone(), release));
    let spy = DeleteSpy {
        uid_validity: Some(42),
        ..DeleteSpy::default()
    };
    let svc = draft_service(&env, &secrets, &append, &spy);
    let draft = svc
        .save(&account_id, None, draft_content("Recovery", false))
        .await
        .unwrap();
    let (attachments, _store) = attachment_service_for(&env);
    let attachment = attachments
        .add(&draft.id, incoming("recovery.txt", b"keep attachment"))
        .await
        .unwrap();
    let worker = svc.clone();
    let id = draft.id.clone();
    let task = tokio::spawn(async move { worker.sync_to_server(&id).await });
    started.notified().await;
    task.abort();
    let _ = task.await;
    drop(svc);
    drop(attachments);
    env.pool.close().await;
    let reopened_env = TempEnv {
        dir: env.dir.clone(),
        pool: rustmail_core::db::open_and_migrate(&env.dir.join("rustmail.db"))
            .await
            .unwrap(),
    };
    reopened_env.pool.mark_interrupted().await.unwrap();
    let svc = draft_service(&reopened_env, &secrets, &append, &spy);
    let (attachments, store) = attachment_service_for(&reopened_env);
    let pending = svc.get(&draft.id).await.unwrap();
    assert!(pending.recovery_required);
    assert!(pending.pending_operation_id.is_some());
    assert!(pending.pending_fingerprint.is_some());
    assert_eq!(pending.append_phase, "append_started");
    let listed = svc.list(&account_id).await.unwrap();
    let recovered = listed.iter().find(|item| item.id == draft.id).unwrap();
    assert_eq!(recovered.send_state, DraftSendState::Active);
    assert_eq!(recovered.remote_uid_validity, Some(42));
    assert_eq!(recovered.copy_operation_id, pending.pending_operation_id);
    assert_eq!(recovered.copy_fingerprint, pending.pending_fingerprint);
    assert_eq!(append.call_count(), 1);
    assert_eq!(attachments.list(&draft.id).await.unwrap().len(), 1);
    assert_eq!(
        store.get(&attachment.blob_sha256).unwrap(),
        b"keep attachment"
    );
    assert_eq!(
        svc.recover_sync(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    assert!(svc
        .save_with_revision(
            &account_id,
            Some(&draft.id),
            draft_content("Late autosave", false),
            Some(draft.content_revision)
        )
        .await
        .is_err());
    reopened_env.pool.close().await;
    env.cleanup().await;
}

#[tokio::test]
async fn interrupted_append_zero_and_multiple_matches_stay_blocked() {
    let env = TempEnv::new("draft-recovery-ambiguous").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut append = DraftAppendFake::ok();
    append.pause = Some((started.clone(), release));
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Ambiguous", false))
        .await
        .unwrap();
    let worker = svc.clone();
    let id = draft.id.clone();
    let task = tokio::spawn(async move { worker.sync_to_server(&id).await });
    started.notified().await;
    task.abort();
    let _ = task.await;
    env.pool.mark_interrupted().await.unwrap();
    let zero = draft_service(
        &env,
        &secrets,
        &append,
        &DeleteSpy {
            invisible: true,
            ..DeleteSpy::default()
        },
    );
    assert!(matches!(
        zero.recover_sync(&draft.id).await.unwrap(),
        DraftSyncState::Failed { .. }
    ));
    assert_eq!(
        zero.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Syncing
    );
    assert!(zero.begin_send(&draft.id, &account_id).await.is_err());
    let first_copy = append.calls.lock().unwrap()[0].clone();
    append.calls.lock().unwrap().push(first_copy);
    assert!(matches!(
        svc.recover_sync(&draft.id).await.unwrap(),
        DraftSyncState::Failed { .. }
    ));
    assert_eq!(
        svc.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Syncing
    );
    assert_eq!(
        append.call_count(),
        2,
        "the second copy was only simulated, not appended by recovery"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn late_append_completion_cannot_overwrite_recovered_operation() {
    let env = TempEnv::new("draft-late-append").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut append = DraftAppendFake::ok();
    append.pause = Some((started.clone(), release.clone()));
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Late", false))
        .await
        .unwrap();
    let worker = svc.clone();
    let id = draft.id.clone();
    let task = tokio::spawn(async move { worker.sync_to_server(&id).await });
    started.notified().await;
    env.pool.mark_interrupted().await.unwrap();
    assert_eq!(
        svc.recover_sync(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    let recovered = svc.get(&draft.id).await.unwrap();
    release.notify_one();
    assert!(
        task.await.unwrap().is_err(),
        "late completion must fail its CAS"
    );
    let after = svc.get(&draft.id).await.unwrap();
    assert_eq!(after.remote_uid, recovered.remote_uid);
    assert_eq!(after.copy_operation_id, recovered.copy_operation_id);
    assert_eq!(after.send_state, DraftSendState::Active);
    assert_eq!(append.call_count(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn confirmed_delete_completes_locally_after_restart_without_server_call() {
    let env = TempEnv::new("draft-delete-confirmed").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let spy = DeleteSpy::default();
    let svc = draft_service(&env, &secrets, &append, &spy);
    let draft = svc
        .save(&account_id, None, draft_content("Confirmed", false))
        .await
        .unwrap();
    assert!(env
        .pool
        .transition_send_state(&draft.id, DraftSendState::Active, DraftSendState::Deleting)
        .await
        .unwrap());
    env.pool.mark_delete_confirmed(&draft.id).await.unwrap();
    env.pool.mark_interrupted().await.unwrap();
    svc.delete(&draft.id).await.unwrap();
    assert!(matches!(
        svc.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    assert!(spy.deleted.lock().unwrap().is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn restart_before_append_releases_only_a_provably_unstarted_sync() {
    let env = TempEnv::new("draft-unstarted-recovery").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Unstarted", false))
        .await
        .unwrap();
    assert!(env
        .pool
        .transition_send_state(&draft.id, DraftSendState::Active, DraftSendState::Syncing)
        .await
        .unwrap());
    env.pool.mark_interrupted().await.unwrap();
    let list = svc.list(&account_id).await.unwrap();
    assert_eq!(
        list.iter()
            .find(|item| item.id == draft.id)
            .unwrap()
            .send_state,
        DraftSendState::Active
    );
    assert_eq!(append.call_count(), 0);

    assert!(env
        .pool
        .transition_send_state(&draft.id, DraftSendState::Active, DraftSendState::Syncing)
        .await
        .unwrap());
    env.pool
        .prepare_append(&draft.id, "operation-pending", "fingerprint-pending")
        .await
        .unwrap();
    env.pool.mark_interrupted().await.unwrap();
    assert!(matches!(
        svc.recover_sync(&draft.id).await.unwrap(),
        DraftSyncState::Failed { .. }
    ));
    assert_eq!(
        svc.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Syncing
    );
    assert_eq!(append.call_count(), 0);
    env.cleanup().await;
}

#[tokio::test]
async fn unconfirmed_delete_after_restart_never_erases_local_draft() {
    let env = TempEnv::new("draft-unconfirmed-delete").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let spy = DeleteSpy {
        invisible: true,
        ..DeleteSpy::default()
    };
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Unconfirmed", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    // Simulate a crashed cleanup whose server result was never persisted.
    assert!(env
        .pool
        .transition_send_state(&draft.id, DraftSendState::Active, DraftSendState::Deleting)
        .await
        .unwrap());
    env.pool.mark_interrupted().await.unwrap();
    let uncertain = draft_service(&env, &secrets, &append, &spy);
    assert!(uncertain.delete(&draft.id).await.is_err());
    assert_eq!(
        uncertain.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Deleting
    );
    assert!(uncertain.begin_send(&draft.id, &account_id).await.is_err());
    uncertain.resolve_uncertain_delete(&draft.id).await.unwrap();
    assert!(matches!(
        uncertain.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    assert!(
        spy.deleted.lock().unwrap().is_empty(),
        "manual resolution is read-only on IMAP"
    );
    env.cleanup().await;
}

async fn add_account_with_folders(
    env: &TempEnv,
    secrets: &Arc<MemorySecretStore>,
    folders: Vec<RemoteMailbox>,
) -> String {
    let probe = FakeProbe::returning(folders);
    let svc = service(&env.pool, &probe, secrets);
    svc.add_account(&sample_input()).await.unwrap().id
}

fn draft_content(subject: &str, html: bool) -> DraftContent {
    DraftContent {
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
        subject: subject.to_string(),
        body: "Текст письма".into(),
        body_html: html.then(|| "<p>HTML <b>письмо</b></p>".to_string()),
        body_format: if html {
            BodyFormat::Html
        } else {
            BodyFormat::Text
        },
        in_reply_to: None,
        references: Vec::new(),
    }
}

#[tokio::test]
async fn draft_save_creates_updates_and_keeps_multiple_drafts() {
    let env = TempEnv::new("draft-save").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());

    // Пустой черновик допустим.
    let empty = DraftContent {
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: String::new(),
        body: String::new(),
        body_html: None,
        body_format: BodyFormat::Text,
        in_reply_to: None,
        references: Vec::new(),
    };
    let created_empty = svc.save(&account_id, None, empty).await.unwrap();
    assert!(!created_empty.id.is_empty());
    assert!(!created_empty.message_id.is_empty());

    // Несколько черновиков одновременно, каждый со своим устойчивым ID.
    let first = svc
        .save(&account_id, None, draft_content("Первый", true))
        .await
        .unwrap();
    let second = svc
        .save(&account_id, None, draft_content("Второй", false))
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    assert_eq!(svc.list(&account_id).await.unwrap().len(), 3);

    // Обновление существующего не создаёт дубликат и сохраняет все поля.
    let updated = svc
        .save(
            &account_id,
            Some(&first.id),
            DraftContent {
                subject: "Обновлённая тема".into(),
                ..draft_content("ignored", true)
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.id, first.id);
    assert_eq!(updated.message_id, first.message_id);
    let list = svc.list(&account_id).await.unwrap();
    assert_eq!(list.len(), 3, "обновление не должно создавать дубликат");
    let loaded = svc.get(&first.id).await.unwrap();
    assert_eq!(loaded.subject, "Обновлённая тема");
    assert_eq!(loaded.body_format, BodyFormat::Html);
    assert_eq!(
        loaded.body_html.as_deref(),
        Some("<p>HTML <b>письмо</b></p>")
    );
    assert_eq!(loaded.to, first.to);
    assert_eq!(loaded.cc, first.cc);
    assert_eq!(loaded.bcc, first.bcc);

    // Валидация и границы.
    let too_long = DraftContent {
        subject: "x".repeat(5001),
        ..draft_content("s", false)
    };
    assert!(matches!(
        svc.save(&account_id, None, too_long).await,
        Err(CoreError::Invalid(_))
    ));
    assert!(matches!(
        svc.save("нет-аккаунта", None, draft_content("s", false))
            .await,
        Err(CoreError::NotFound(_))
    ));
    assert!(matches!(
        svc.save(
            &account_id,
            Some("нет-черновика"),
            draft_content("s", false)
        )
        .await,
        Err(CoreError::NotFound(_))
    ));

    // Чужой аккаунт не может перезаписать черновик.
    let mut other_input = sample_input();
    other_input.email = "other@example.com".into();
    let other_id = service(
        &env.pool,
        &FakeProbe::returning(default_folders()),
        &secrets,
    )
    .add_account(&other_input)
    .await
    .unwrap()
    .id;
    assert!(matches!(
        svc.save(&other_id, Some(&first.id), draft_content("чужой", false))
            .await,
        Err(CoreError::Invalid(_))
    ));
    assert_eq!(
        svc.get(&first.id).await.unwrap().subject,
        "Обновлённая тема"
    );

    env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_without_drafts_folder_is_local_only() {
    let env = TempEnv::new("draft-local-only").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());

    let draft = svc
        .save(&account_id, None, draft_content("Без папки", false))
        .await
        .unwrap();
    let state = svc.sync_to_server(&draft.id).await.unwrap();
    assert!(matches!(state, DraftSyncState::LocalOnly { .. }));
    assert_eq!(append.call_count(), 0);

    // Локальный черновик и текст ошибки синхронизации сохранены.
    let loaded = svc.get(&draft.id).await.unwrap();
    assert_eq!(loaded.remote_uid, None);
    assert!(loaded.sync_error.is_some());
    assert_eq!(loaded.subject, "Без папки");
    env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_append_failure_keeps_local_draft() {
    let env = TempEnv::new("draft-sync-fail").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![
            remote("INBOX", "INBOX", MailboxRole::Inbox),
            remote("Drafts", "Drafts", MailboxRole::Drafts),
        ],
    )
    .await;
    let append = DraftAppendFake::failing("сервер отклонил APPEND");
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());

    let draft = svc
        .save(&account_id, None, draft_content("Не уйдёт", true))
        .await
        .unwrap();
    let state = svc.sync_to_server(&draft.id).await.unwrap();
    match state {
        DraftSyncState::Failed { reason } => assert!(reason.contains("APPEND")),
        other => panic!("ожидалась Failed, получено {other:?}"),
    }
    let loaded = svc.get(&draft.id).await.unwrap();
    assert_eq!(loaded.remote_uid, None);
    assert!(loaded.sync_error.is_some());
    assert_eq!(loaded.body_html, draft.body_html);
    assert_eq!(svc.list(&account_id).await.unwrap().len(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_resync_replaces_remote_copy_without_duplicates() {
    let env = TempEnv::new("draft-resync").await;
    let secrets = Arc::new(MemorySecretStore::new());
    // Mail.ru не отдаёт SPECIAL-USE: папка находится по имени «Черновики».
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![
            remote("INBOX", "INBOX", MailboxRole::Inbox),
            remote("Черновики", "Черновики", MailboxRole::Custom),
        ],
    )
    .await;
    let append = DraftAppendFake::ok();
    let delete = DeleteSpy::default();
    let svc = draft_service(&env, &secrets, &append, &delete);

    let draft = svc
        .save(&account_id, None, draft_content("Отправляемый", true))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    {
        let calls = append.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Черновики");
        assert!(calls[0].1.contains("\\Draft"), "флаг \\Draft обязателен");
        let raw = String::from_utf8_lossy(&calls[0].2);
        assert!(
            raw.contains(&draft.message_id),
            "MIME должен содержать стабильный Message-ID"
        );
    }
    let synced = svc.get(&draft.id).await.unwrap();
    assert_eq!(synced.remote_uid, Some(10));
    assert_eq!(synced.remote_key.as_deref(), Some("Черновики"));
    assert!(synced.sync_error.is_none());
    assert!(delete.deleted.lock().unwrap().is_empty());

    // Повторная синхронизация без изменений: старая копия удаляется,
    // черновик остаётся один.
    let second = svc.sync_to_server(&draft.id).await.unwrap();
    assert_eq!(second, DraftSyncState::Synced);
    assert_eq!(append.call_count(), 2);
    assert_eq!(
        delete.deleted.lock().unwrap().as_slice(),
        [("Черновики".to_string(), vec![10])]
    );
    let synced = svc.get(&draft.id).await.unwrap();
    assert_eq!(synced.remote_uid, Some(11));
    assert_eq!(svc.list(&account_id).await.unwrap().len(), 1);

    // Удаление черновика удаляет и серверную копию.
    svc.delete(&draft.id).await.unwrap();
    assert!(matches!(
        svc.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(delete.deleted.lock().unwrap().last().unwrap().1, vec![11]);
    env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_without_reported_uid_recovers_identity_and_failed_delete_keeps_local() {
    let env = TempEnv::new("draft-uid-none").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![
            remote("INBOX", "INBOX", MailboxRole::Inbox),
            remote("Drafts", "Drafts", MailboxRole::Drafts),
        ],
    )
    .await;
    let append = DraftAppendFake::ok_without_uid();
    let delete = DeleteSpy::default();
    let svc = draft_service(&env, &secrets, &append, &delete);

    let draft = svc
        .save(&account_id, None, draft_content("Без UID", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    assert_eq!(svc.get(&draft.id).await.unwrap().remote_uid, Some(10));

    // При ошибке серверного удаления локальная запись сохраняет идентичность.
    let append_with_uid = DraftAppendFake::ok();
    let delete_failing = DeleteSpy {
        fail: true,
        ..DeleteSpy::default()
    };
    let failing_svc = draft_service(&env, &secrets, &append_with_uid, &delete_failing);
    let draft = failing_svc
        .save(&account_id, None, draft_content("Сбой удаления", false))
        .await
        .unwrap();
    assert_eq!(
        failing_svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    assert_eq!(
        failing_svc.get(&draft.id).await.unwrap().remote_uid,
        Some(10)
    );
    assert!(failing_svc.delete(&draft.id).await.is_err());
    let preserved = failing_svc.get(&draft.id).await.unwrap();
    assert_eq!(preserved.remote_uid, Some(10));
    assert!(preserved.sync_error.is_some());
    env.cleanup().await;
}

#[tokio::test]
async fn draft_append_without_uid_does_not_reappend_when_search_is_inconclusive() {
    let env = TempEnv::new("draft-uid-unknown").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok_without_uid();
    let search = DeleteSpy {
        invisible: true,
        ..DeleteSpy::default()
    };
    let svc = draft_service(&env, &secrets, &append, &search);
    let draft = svc
        .save(&account_id, None, draft_content("Unknown UID", false))
        .await
        .unwrap();
    assert!(matches!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Failed { .. }
    ));
    let pending = svc.get(&draft.id).await.unwrap();
    assert_eq!(pending.remote_key.as_deref(), Some("Drafts"));
    assert_eq!(pending.remote_uid, None);
    assert!(matches!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Failed { .. }
    ));
    assert_eq!(append.call_count(), 1, "no blind APPEND on retry");
    // A possible server-side APPEND now blocks SMTP as well. Only an explicit
    // zero-match decision may release the draft for sending.
    assert!(svc.begin_send(&draft.id, &account_id).await.is_err());
    svc.resolve_uncertain_append(&draft.id).await.unwrap();
    svc.begin_send(&draft.id, &account_id).await.unwrap();
    svc.record_send_result(&draft.id, DraftSendState::SentPendingCleanup)
        .await
        .unwrap();
    assert!(svc.begin_send(&draft.id, &account_id).await.is_err());
    svc.delete(&draft.id).await.unwrap();
    assert!(matches!(
        svc.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(append.call_count(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn confirmed_send_cleanup_can_retry_after_restart_without_smtp() {
    let env = TempEnv::new("draft-cleanup-restart").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let failing = DeleteSpy {
        fail: true,
        ..DeleteSpy::default()
    };
    let svc = draft_service(&env, &secrets, &append, &failing);
    let draft = svc
        .save(&account_id, None, draft_content("Cleanup", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    svc.begin_send(&draft.id, &account_id).await.unwrap();
    assert!(
        svc.begin_send(&draft.id, &account_id).await.is_err(),
        "second send is blocked"
    );
    svc.record_send_result(&draft.id, DraftSendState::SentPendingCleanup)
        .await
        .unwrap();
    assert!(svc.delete(&draft.id).await.is_err());
    assert_eq!(
        svc.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Deleting
    );
    let working = DeleteSpy {
        deleted: failing.deleted.clone(),
        ..DeleteSpy::default()
    };
    drop(svc);
    env.pool.close().await;
    let reopened_pool = rustmail_core::db::open_and_migrate(&env.dir.join("rustmail.db"))
        .await
        .unwrap();
    reopened_pool.mark_interrupted().await.unwrap();
    let reopened_env = TempEnv {
        dir: env.dir.clone(),
        pool: reopened_pool,
    };
    let restarted = draft_service(&reopened_env, &secrets, &append, &working);
    restarted.delete(&draft.id).await.unwrap();
    assert!(matches!(
        restarted.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(append.call_count(), 1, "cleanup must not send or append");
    reopened_env.pool.close().await;
    env.cleanup().await;
}

#[tokio::test]
async fn uncertain_send_requires_explicit_resolution_before_retry() {
    let env = TempEnv::new("draft-indeterminate").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Uncertain", false))
        .await
        .unwrap();
    svc.begin_send(&draft.id, &account_id).await.unwrap();
    assert!(svc
        .save(
            &account_id,
            Some(&draft.id),
            draft_content("late autosave", false),
        )
        .await
        .is_err());
    svc.record_send_result(&draft.id, DraftSendState::Indeterminate)
        .await
        .unwrap();
    assert!(svc.begin_send(&draft.id, &account_id).await.is_err());
    assert!(svc.delete(&draft.id).await.is_err());
    let restarted = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    assert_eq!(
        restarted.get(&draft.id).await.unwrap().send_state,
        DraftSendState::Indeterminate
    );
    restarted
        .resolve_uncertain_send(&draft.id, false)
        .await
        .unwrap();
    restarted.begin_send(&draft.id, &account_id).await.unwrap();
    env.cleanup().await;
}

#[tokio::test]
async fn duplicate_server_drafts_are_never_deleted_by_message_id_alone() {
    let env = TempEnv::new("draft-duplicate-server").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let spy = DeleteSpy::default();
    let svc = draft_service(&env, &secrets, &append, &spy);
    let draft = svc
        .save(&account_id, None, draft_content("Duplicate", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    let raw = append.calls.lock().unwrap()[0].2.clone();
    append
        .append(
            &ImapEndpoint {
                host: "localhost".into(),
                port: 993,
                security: rustmail_core::domain::account::ImapSecurity::Tls,
            },
            &ImapCredentials {
                username: "test".into(),
                password: "unused".into(),
            },
            "Drafts",
            "\\Draft",
            &raw,
        )
        .await
        .unwrap();
    assert!(svc.delete(&draft.id).await.is_err());
    assert!(spy.deleted.lock().unwrap().is_empty());
    assert!(svc.get(&draft.id).await.is_ok());
    env.cleanup().await;
}

#[tokio::test]
async fn in_flight_append_blocks_send_autosave_and_delete() {
    let env = TempEnv::new("draft-sync-race").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut append = DraftAppendFake::ok();
    append.pause = Some((started.clone(), release.clone()));
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(&account_id, None, draft_content("Race", false))
        .await
        .unwrap();
    let worker = svc.clone();
    let draft_id = draft.id.clone();
    let task = tokio::spawn(async move { worker.sync_to_server(&draft_id).await });
    started.notified().await;
    assert!(svc.begin_send(&draft.id, &account_id).await.is_err());
    assert!(svc
        .save(
            &account_id,
            Some(&draft.id),
            draft_content("Late autosave", false)
        )
        .await
        .is_err());
    assert!(svc.delete(&draft.id).await.is_err());
    release.notify_one();
    assert_eq!(task.await.unwrap().unwrap(), DraftSyncState::Synced);
    assert_eq!(svc.get(&draft.id).await.unwrap().subject, draft.subject);
    env.cleanup().await;
}

#[tokio::test]
async fn in_flight_cleanup_blocks_send_and_sync() {
    let env = TempEnv::new("draft-delete-race").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let spy = DeleteSpy {
        pause_delete: Some((started.clone(), release.clone())),
        ..DeleteSpy::default()
    };
    let svc = draft_service(&env, &secrets, &append, &spy);
    let draft = svc
        .save(&account_id, None, draft_content("Delete race", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    let worker = svc.clone();
    let draft_id = draft.id.clone();
    let task = tokio::spawn(async move { worker.delete(&draft_id).await });
    started.notified().await;
    assert!(svc.begin_send(&draft.id, &account_id).await.is_err());
    assert!(svc.sync_to_server(&draft.id).await.is_err());
    release.notify_one();
    task.await.unwrap().unwrap();
    assert!(matches!(
        svc.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    env.cleanup().await;
}

#[tokio::test]
async fn changed_uidvalidity_uses_verified_search_before_cleanup() {
    let env = TempEnv::new("draft-version-change").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let spy = DeleteSpy::default();
    let svc = draft_service(&env, &secrets, &append, &spy);
    let draft = svc
        .save(&account_id, None, draft_content("Version", false))
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    let changed = DeleteSpy {
        uid_validity: Some(2),
        ..spy.clone()
    };
    let restarted = draft_service(&env, &secrets, &append, &changed);
    restarted.delete(&draft.id).await.unwrap();
    assert_eq!(
        changed.checked_versions.lock().unwrap().last().copied(),
        Some((Some(10), Some(1), 2))
    );
    assert_eq!(changed.deleted.lock().unwrap().last().unwrap().1, vec![10]);
    env.cleanup().await;
}

#[tokio::test]
async fn interrupted_cleanup_state_can_retry_without_smtp() {
    let env = TempEnv::new("draft-delete-restart").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(
        &env,
        &secrets,
        vec![remote("Drafts", "Drafts", MailboxRole::Drafts)],
    )
    .await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    let draft = svc
        .save(
            &account_id,
            None,
            draft_content("Interrupted cleanup", false),
        )
        .await
        .unwrap();
    assert_eq!(
        svc.sync_to_server(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    assert!(env
        .pool
        .transition_send_state(&draft.id, DraftSendState::Active, DraftSendState::Deleting)
        .await
        .unwrap());
    env.pool.mark_interrupted().await.unwrap();
    let restarted = draft_service(&env, &secrets, &append, &DeleteSpy::default());
    restarted.delete(&draft.id).await.unwrap();
    assert_eq!(append.call_count(), 1);
    assert!(matches!(
        restarted.get(&draft.id).await,
        Err(CoreError::NotFound(_))
    ));
    env.cleanup().await;
}

/* ---------- Этап 6.5: вложения черновиков и MIME ---------- */

fn attachment_service_for(env: &TempEnv) -> (DraftAttachmentService, Arc<BlobStore>) {
    let store = Arc::new(BlobStore::open(env.data_dir()).unwrap());
    let service = DraftAttachmentService::new(
        Arc::new(env.pool.clone()),
        BlobRepo::new(env.pool.clone()),
        store.clone(),
    );
    (service, store)
}

fn incoming(name: &str, data: &'static [u8]) -> IncomingAttachment {
    IncomingAttachment {
        file_name: name.into(),
        claimed_mime: None,
        reader: Box::new(std::io::Cursor::new(data)),
    }
}

#[tokio::test]
async fn draft_attachments_add_dedupe_remove_and_restore_after_restart() {
    let env = TempEnv::new("attachments-crud").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let svc = draft_service(
        &env,
        &secrets,
        &DraftAppendFake::ok(),
        &DeleteSpy::default(),
    );
    let draft = svc
        .save(&account_id, None, draft_content("С файлами", false))
        .await
        .unwrap();
    let (attach, store) = attachment_service_for(&env);

    let pdf = "%PDF-1.7 тест".as_bytes();
    let first = attach
        .add(&draft.id, incoming("Отчёт 2026.pdf", pdf))
        .await
        .unwrap();
    assert_eq!(first.file_name, "Отчёт 2026.pdf");
    assert_eq!(first.mime_type, "application/pdf");
    assert_eq!(first.size as usize, "%PDF-1.7 тест".len());
    assert!(store.exists(&first.blob_sha256).unwrap());

    // Повторное добавление того же файла не создаёт дубликат.
    let duplicate = attach
        .add(&draft.id, incoming("Отчёт 2026.pdf", pdf))
        .await
        .unwrap();
    assert_eq!(duplicate.id, first.id);
    assert_eq!(attach.list(&draft.id).await.unwrap().len(), 1);

    let second = attach
        .add(&draft.id, incoming("notes.txt", b"hello"))
        .await
        .unwrap();
    assert_eq!(second.mime_type, "text/plain");
    assert_eq!(attach.list(&draft.id).await.unwrap().len(), 2);

    // Удаление из черновика убирает строку, соседнее вложение остаётся.
    attach.remove(&draft.id, second.id).await.unwrap();
    let rest = attach.list(&draft.id).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].id, first.id);

    // Имитация перезапуска: новый сервис и новое BlobStore поверх диска.
    let (restarted, restarted_store) = attachment_service_for(&env);
    let restored = restarted.list(&draft.id).await.unwrap();
    assert_eq!(restored, rest);
    assert_eq!(restarted_store.get(&first.blob_sha256).unwrap(), pdf);
    env.cleanup().await;
}

#[tokio::test]
async fn draft_attachments_sanitize_names_allow_empty_and_enforce_limits() {
    let env = TempEnv::new("attachments-limits").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let svc = draft_service(
        &env,
        &secrets,
        &DraftAppendFake::ok(),
        &DeleteSpy::default(),
    );
    let draft = svc
        .save(&account_id, None, draft_content("Лимиты", false))
        .await
        .unwrap();
    let (attach, _) = attachment_service_for(&env);

    // Path traversal и управляющие символы вырезаются на backend.
    let sanitized = attach
        .add(&draft.id, incoming("..\\..\\evil\u{0007}.bin", b"x"))
        .await
        .unwrap();
    assert_eq!(sanitized.file_name, "evil.bin");
    assert_eq!(sanitized.mime_type, "application/octet-stream");

    // Пустой файл допустим.
    let empty = attach
        .add(&draft.id, incoming("empty.txt", b""))
        .await
        .unwrap();
    assert_eq!(empty.size, 0);

    // Файл сверх лимита отклоняется.
    let big_data = vec![b'a'; (MAX_ATTACHMENT_BYTES + 1) as usize];
    let err = attach
        .add(
            &draft.id,
            IncomingAttachment {
                file_name: "big.bin".into(),
                claimed_mime: None,
                reader: Box::new(std::io::Cursor::new(big_data)),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");

    // Лимит количества вложений.
    for index in 0..(MAX_ATTACHMENTS_PER_DRAFT - 2) {
        let name = format!("f{index}.txt");
        attach
            .add(
                &draft.id,
                IncomingAttachment {
                    file_name: name,
                    claimed_mime: None,
                    reader: Box::new(std::io::Cursor::new(b"1".to_vec())),
                },
            )
            .await
            .unwrap();
    }
    let err = attach
        .add(&draft.id, incoming("extra.txt", b"1"))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_mime_mixed_with_attachments_keeps_alternative_and_hides_bcc() {
    let env = TempEnv::new("mail-mime-attach").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    let mut input = mail_input(&account_id);
    input.bcc = vec!["hidden@example.com".into()];
    input.html = Some("<p>Привет</p>".into());
    let mut mail = svc.validate(&input).await.unwrap();
    mail.attachments = vec![
        OutboundAttachment {
            file_name: "договор.pdf".into(),
            mime_type: "application/pdf".into(),
            content: b"%PDF-1.7".to_vec(),
        },
        OutboundAttachment {
            file_name: "empty.txt".into(),
            mime_type: "text/plain".into(),
            content: Vec::new(),
        },
    ];
    let (raw, envelope) = build_mime(&mail).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let lower = text.to_ascii_lowercase();

    let mixed_at = lower
        .find("multipart/mixed")
        .expect("нужен multipart/mixed");
    let alt_at = lower
        .find("multipart/alternative")
        .expect("alternative должен быть внутри mixed");
    assert!(alt_at > mixed_at, "alternative вложен в mixed");
    assert!(lower.contains("content-disposition: attachment"));
    assert_eq!(
        lower.matches("content-disposition: attachment").count(),
        2,
        "по одной части на вложение"
    );
    assert!(lower.contains("application/pdf"));
    assert!(lower.contains("filename"), "{text}");
    // Unicode-имя закодировано (RFC 2047/2231), сырого слова нет в заголовке.
    assert!(lower.contains("=?utf-8") || lower.contains("filename*="));
    assert!(!text.contains("hidden@example.com"));
    assert!(!lower.contains("\r\nbcc:"));
    assert!(envelope.recipients.contains(&"hidden@example.com".into()));

    // Письмо без вложений по-прежнему без multipart/mixed.
    let mut plain = svc.validate(&mail_input(&account_id)).await.unwrap();
    plain.attachments.clear();
    let (raw_plain, _) = build_mime(&plain).unwrap();
    let plain_text = String::from_utf8_lossy(&raw_plain).to_ascii_lowercase();
    assert!(!plain_text.contains("multipart/mixed"));
    env.cleanup().await;
}

#[tokio::test]
async fn mail_send_failure_keeps_draft_and_its_attachments() {
    let env = TempEnv::new("mail-fail-keeps-draft").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::new(Err("сервер отклонил письмо".into()));
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);
    let draft_svc = draft_service(
        &env,
        &secrets,
        &DraftAppendFake::ok(),
        &DeleteSpy::default(),
    );
    let draft = draft_svc
        .save(&account_id, None, draft_content("С вложением", false))
        .await
        .unwrap();
    let (attach, _) = attachment_service_for(&env);
    let saved = attach
        .add(&draft.id, incoming("a.txt", b"data"))
        .await
        .unwrap();

    let result = svc.send(&mail_input(&account_id)).await;
    assert!(result.is_err(), "SMTP-ошибка должна вернуться вызывающему");

    // Черновик и вложения не тронуты.
    assert!(draft_svc.get(&draft.id).await.is_ok());
    let left = attach.list(&draft.id).await.unwrap();
    assert_eq!(left, vec![saved]);
    env.cleanup().await;
}

#[tokio::test]
async fn reply_adds_in_reply_to_and_references_without_bcc_leak() {
    let env = TempEnv::new("mail-reply").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_smtp(&env, &secrets).await;
    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let svc = mail_service(&env, &secrets, &transport, &append);

    let mut input = mail_input(&account_id);
    input.subject = "Re: Исходное".into();
    input.in_reply_to = Some("<orig-1@example.com>".into());
    input.references = vec![
        "<orig-1@example.com>".into(),
        "<ORIG-1@example.com>".into(),
        "<root@example.com>".into(),
    ];
    input.bcc = vec!["hidden@example.com".into()];

    let mail = svc.validate(&input).await.unwrap();
    let (raw, _envelope) = build_mime(&mail).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains("in-reply-to: <orig-1@example.com>"),
        "{text}"
    );
    assert!(
        lower.contains("references: <orig-1@example.com> <root@example.com>"),
        "{text}"
    );
    assert!(!text.contains("hidden@example.com"));
    env.cleanup().await;
}

#[tokio::test]
async fn reply_rejects_header_injection_and_draft_persists_reply_headers() {
    let env = TempEnv::new("draft-reply").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let account_id = add_account_with_folders(&env, &secrets, default_folders()).await;
    let append = DraftAppendFake::ok();
    let svc = draft_service(&env, &secrets, &append, &DeleteSpy::default());

    let mut bad = draft_content("Re: x", false);
    bad.in_reply_to = Some("<a@b>\r\nBcc: evil@example.com".into());
    assert!(
        svc.save(&account_id, None, bad).await.is_err(),
        "header injection должен отклоняться"
    );

    let mut good = draft_content("Re: Исходное", false);
    good.in_reply_to = Some("<orig-1@example.com>".into());
    good.references = vec!["<orig-1@example.com>".into(), "<root@example.com>".into()];
    let saved = svc.save(&account_id, None, good).await.unwrap();
    let loaded = svc.get(&saved.id).await.unwrap();
    assert_eq!(loaded.in_reply_to.as_deref(), Some("<orig-1@example.com>"));
    assert_eq!(
        loaded.references,
        vec![
            "<orig-1@example.com>".to_string(),
            "<root@example.com>".to_string()
        ]
    );

    // Обычный черновик без ответа остаётся без заголовков.
    let plain = svc
        .save(&account_id, None, draft_content("Обычное", false))
        .await
        .unwrap();
    assert_eq!(plain.in_reply_to, None);
    assert!(plain.references.is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn auth_kind_schema_is_typed_and_rejects_unknown_values() {
    let env = TempEnv::new("auth-kind-schema").await;
    let repo = AccountRepo::new(env.pool.clone());

    let schema = sqlx::query_scalar::<_, String>(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'accounts'",
    )
    .fetch_one(&env.pool)
    .await
    .unwrap();
    assert!(schema.contains("auth_kind"));
    assert!(schema.contains("NOT NULL"));
    assert!(schema.contains("'password'"));
    assert!(schema.contains("'oauth2'"));

    let account = sample_account("auth-password-1");
    let record = repo.create(&account).await.unwrap();
    assert_eq!(record.auth_kind, AuthKind::Password);
    assert_eq!(record.secret_ref, "rustmail:auth-password-1");
    let raw: String = sqlx::query_scalar("SELECT auth_kind FROM accounts WHERE id = ?1")
        .bind(&account.id)
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(raw, "password");
    assert_eq!(
        repo.get(&account.id).await.unwrap().unwrap().auth_kind,
        AuthKind::Password
    );

    let err = sqlx::query("UPDATE accounts SET auth_kind = 'kerberos' WHERE id = ?1")
        .bind(&account.id)
        .execute(&env.pool)
        .await
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("check"), "{err}");

    let mut conn = env.pool.acquire().await.unwrap();
    sqlx::query("PRAGMA ignore_check_constraints = ON")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET auth_kind = 'kerberos' WHERE id = ?1")
        .bind(&account.id)
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);

    let err = repo.get(&account.id).await.unwrap_err();
    assert!(
        matches!(err, CoreError::Integrity(_)),
        "неожиданная ошибка: {err:?}"
    );
    assert!(err.to_string().contains("auth_kind"), "{err}");
    assert!(err.to_string().contains("kerberos"), "{err}");
    env.cleanup().await;
}

struct TrackingSecrets {
    inner: MemorySecretStore,
    reads: Mutex<Vec<String>>,
}

impl TrackingSecrets {
    fn new() -> Self {
        Self {
            inner: MemorySecretStore::new(),
            reads: Mutex::new(Vec::new()),
        }
    }

    fn read_keys(&self) -> Vec<String> {
        self.reads.lock().unwrap().clone()
    }

    fn peek(&self, key: &str) -> rustmail_core::CoreResult<Option<String>> {
        self.inner.get(key)
    }
}

impl SecretStore for TrackingSecrets {
    fn set(&self, key: &str, secret: &str) -> rustmail_core::CoreResult<()> {
        self.inner.set(key, secret)
    }

    fn get(&self, key: &str) -> rustmail_core::CoreResult<Option<String>> {
        self.reads.lock().unwrap().push(key.to_string());
        self.inner.get(key)
    }

    fn delete(&self, key: &str) -> rustmail_core::CoreResult<()> {
        self.inner.delete(key)
    }
}

#[tokio::test]
async fn oauth2_account_is_rejected_by_password_scenarios() {
    let env = TempEnv::new("oauth-guard").await;
    let secrets = Arc::new(TrackingSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());

    let mut oauth = sample_account("oauth-1");
    oauth.email = "oauth@example.com".into();
    oauth.auth_kind = AuthKind::Oauth2;
    oauth.oauth_provider = Some(rustmail_core::domain::account::OAuthProvider::Google);
    oauth.oauth_subject = Some("oauth@example.com".into());
    oauth.oauth_secret_ref = Some("rustmail-oauth:oauth-1:v1".into());
    oauth.oauth_secret_version = Some(1);
    oauth.secret_ref = "rustmail-oauth:oauth-1".into();
    oauth.smtp_secret_ref = Some("rustmail-smtp-oauth:oauth-1".into());
    oauth.smtp_username = Some("oauth@example.com".into());
    oauth.smtp_auth = Some("password".into());
    repo.create(&oauth).await.unwrap();
    secrets.set(&oauth.secret_ref, "not-a-password").unwrap();
    secrets
        .set(oauth.oauth_secret_ref.as_deref().unwrap(), "refresh-token")
        .unwrap();
    secrets
        .set(
            oauth.smtp_secret_ref.as_deref().unwrap(),
            "not-smtp-password",
        )
        .unwrap();
    assert_eq!(
        repo.get(&oauth.id).await.unwrap().unwrap().auth_kind,
        AuthKind::Oauth2
    );

    let probe = FakeProbe::returning(default_folders());
    let svc = AccountService::new(
        Arc::new(probe.clone()),
        secrets.clone(),
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
    );
    let err = svc.refresh_mailboxes(&oauth.id).await.unwrap_err();
    assert!(matches!(err, CoreError::Unsupported(_)), "{err:?}");
    assert_eq!(probe.call_count(), 0);
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());

    let err = svc
        .set_smtp_settings(
            &oauth.id,
            &SmtpSettingsInput {
                host: "smtp.example.com".into(),
                port: 465,
                security: "tls".into(),
                username: "oauth@example.com".into(),
                password: "new-password".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Unsupported(_)), "{err:?}");
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());
    assert!(secrets.peek(&smtp_secret_ref(&oauth.id)).unwrap().is_none());

    let view = svc
        .list_accounts()
        .await
        .unwrap()
        .into_iter()
        .find(|v| v.id == oauth.id)
        .unwrap();
    assert_eq!(view.auth_kind, AuthKind::Oauth2);
    assert!(!view.smtp.as_ref().unwrap().has_password);
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());

    let transport = FakeTransport::delivered();
    let append = FakeAppend::ok();
    let mail = MailSendService {
        transport: Arc::new(transport.clone()),
        secrets: secrets.clone(),
        accounts: AccountRepo::new(env.pool.clone()),
        mailboxes: MailboxRepo::new(env.pool.clone()),
        append: Arc::new(append.clone()),
    };
    let err = mail.smtp_setup(&oauth.id).await.unwrap_err();
    assert!(matches!(err, CoreError::Unsupported(_)), "{err:?}");
    assert_eq!(transport.call_count(), 0);
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());

    let sync_probe = FakeProbe::returning(default_folders());
    let sync = SyncService::new(
        Arc::new(sync_probe.clone()),
        Arc::new(RefreshFetcher::with_sent(1)),
        secrets.clone(),
        BlobStore::open(env.data_dir()).unwrap(),
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        MessageRepo::new(env.pool.clone()),
    );
    let err = sync.sync_account(&oauth.id, |_| {}).await.unwrap_err();
    assert!(matches!(err, CoreError::Unsupported(_)), "{err:?}");
    assert_eq!(sync_probe.call_count(), 0);
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());

    MailboxRepo::new(env.pool.clone())
        .create(&NewMailbox {
            account_id: oauth.id.clone(),
            remote_key: "Drafts".into(),
            name: "Черновики".into(),
            role: "drafts".into(),
            delimiter: Some("/".into()),
            uid_validity: None,
            uid_next: None,
            last_uid: None,
            modseq: None,
            flags_synced_modseq: None,
            last_sync_at: None,
            total_count: 0,
            unread_count: 0,
        })
        .await
        .unwrap();
    let draft_append = DraftAppendFake::ok();
    let delete = DeleteSpy::default();
    let drafts = DraftService::new(
        Arc::new(env.pool.clone()),
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        secrets.clone(),
        Arc::new(draft_append.clone()),
        Arc::new(delete.clone()),
    );
    let draft = drafts
        .save(&oauth.id, None, draft_content("OAuth", false))
        .await
        .unwrap();
    let state = drafts.sync_to_server(&draft.id).await.unwrap();
    match state {
        DraftSyncState::LocalOnly { reason } => {
            assert!(reason.contains("oauth2"), "{reason}");
        }
        other => panic!("неожиданное состояние черновика: {other:?}"),
    }
    assert!(draft_append.calls.lock().unwrap().is_empty());
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());

    svc.delete_account(&oauth.id).await.unwrap();
    assert!(secrets.read_keys().is_empty(), "{:?}", secrets.read_keys());
    assert_eq!(
        secrets
            .peek(oauth.oauth_secret_ref.as_deref().unwrap())
            .unwrap(),
        None
    );
    assert_eq!(
        secrets.peek(&oauth.secret_ref).unwrap(),
        Some("not-a-password".into())
    );
    assert_eq!(
        secrets
            .peek(oauth.smtp_secret_ref.as_deref().unwrap())
            .unwrap(),
        Some("not-smtp-password".into())
    );
    env.cleanup().await;
}

#[tokio::test]
async fn password_account_keeps_password_secret_ref_and_connects() {
    let env = TempEnv::new("password-secret-ref").await;
    let secrets = Arc::new(MemorySecretStore::new());
    let probe = FakeProbe::returning(default_folders());
    let svc = service(&env.pool, &probe, &secrets);
    let view = svc.add_account(&sample_input()).await.unwrap();
    assert_eq!(view.auth_kind, AuthKind::Password);

    let record = AccountRepo::new(env.pool.clone())
        .get(&view.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.secret_ref, format!("rustmail:{}", view.id));
    assert_eq!(
        secrets.get(&record.secret_ref).unwrap().as_deref(),
        Some(PASSWORD)
    );
    assert_eq!(probe.call_count(), 1);

    let refreshed = svc.refresh_mailboxes(&view.id).await.unwrap();
    assert_eq!(refreshed.auth_kind, AuthKind::Password);
    assert_eq!(probe.call_count(), 2);
    env.cleanup().await;
}

// ---- OAuth Infrastructure: token manager, очередь удаления секретов, flow ----

type SecretSetHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct ControllableSecrets {
    items: Mutex<HashMap<String, String>>,
    deleted: Mutex<Vec<String>>,
    fail_set_prefix: Mutex<Option<String>>,
    fail_delete_prefix: Mutex<Option<String>>,
    on_set: Mutex<Option<SecretSetHook>>,
}

impl ControllableSecrets {
    fn new() -> Self {
        Self::default()
    }

    fn insert(&self, key: &str, value: &str) {
        self.items
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
    }

    fn peek(&self, key: &str) -> Option<String> {
        self.items.lock().unwrap().get(key).cloned()
    }

    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.items.lock().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    fn deleted(&self) -> Vec<String> {
        self.deleted.lock().unwrap().clone()
    }

    fn fail_set(&self, prefix: &str) {
        *self.fail_set_prefix.lock().unwrap() = Some(prefix.to_string());
    }

    fn clear_fail_set(&self) {
        *self.fail_set_prefix.lock().unwrap() = None;
    }

    fn fail_delete(&self, prefix: &str) {
        *self.fail_delete_prefix.lock().unwrap() = Some(prefix.to_string());
    }

    fn clear_fail_delete(&self) {
        *self.fail_delete_prefix.lock().unwrap() = None;
    }

    fn on_set(&self, hook: impl Fn(&str) + Send + Sync + 'static) {
        *self.on_set.lock().unwrap() = Some(Arc::new(hook));
    }
}

impl SecretStore for ControllableSecrets {
    fn set(&self, key: &str, secret: &str) -> rustmail_core::CoreResult<()> {
        if self
            .fail_set_prefix
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|prefix| key.starts_with(prefix))
        {
            return Err(CoreError::Secret("injected set failure".into()));
        }
        self.insert(key, secret);
        let hook = self.on_set.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(key);
        }
        Ok(())
    }

    fn get(&self, key: &str) -> rustmail_core::CoreResult<Option<String>> {
        Ok(self.peek(key))
    }

    fn delete(&self, key: &str) -> rustmail_core::CoreResult<()> {
        if self
            .fail_delete_prefix
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|prefix| key.starts_with(prefix))
        {
            return Err(CoreError::Secret("injected delete failure".into()));
        }
        self.items.lock().unwrap().remove(key);
        self.deleted.lock().unwrap().push(key.to_string());
        Ok(())
    }
}

type FakeExchange = (
    Result<TokenSet, TokenError>,
    Result<UserIdentity, TokenError>,
);

const TEST_GOOGLE_CLIENT_ID: &str = "123-abc.apps.googleusercontent.com";

struct FakeOAuthBackend {
    client_id: &'static str,
    exchanges: Mutex<VecDeque<FakeExchange>>,
    refresh_responses: Mutex<Vec<(String, Result<TokenSet, TokenError>)>>,
    current_identity: Mutex<Result<UserIdentity, TokenError>>,
    refresh_calls: Mutex<Vec<String>>,
}

impl FakeOAuthBackend {
    fn with_exchanges(exchanges: Vec<FakeExchange>) -> Self {
        Self {
            client_id: TEST_GOOGLE_CLIENT_ID,
            exchanges: Mutex::new(exchanges.into()),
            refresh_responses: Mutex::new(Vec::new()),
            current_identity: Mutex::new(Err(TokenError::Protocol)),
            refresh_calls: Mutex::new(Vec::new()),
        }
    }

    fn with_refresh(responses: Vec<(String, Result<TokenSet, TokenError>)>) -> Self {
        Self {
            client_id: TEST_GOOGLE_CLIENT_ID,
            exchanges: Mutex::new(VecDeque::new()),
            refresh_responses: Mutex::new(responses),
            current_identity: Mutex::new(Err(TokenError::Protocol)),
            refresh_calls: Mutex::new(Vec::new()),
        }
    }

    fn refresh_calls(&self) -> Vec<String> {
        self.refresh_calls.lock().unwrap().clone()
    }
}

impl OAuthBackend for FakeOAuthBackend {
    fn client_id(&self) -> &str {
        self.client_id
    }

    fn exchange_code<'a>(
        &'a self,
        _code: &'a str,
        _verifier: &'a str,
        _redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<TokenSet, TokenFailure>> {
        let (tokens_result, identity) = self
            .exchanges
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((Err(TokenError::Protocol), Err(TokenError::Protocol)));
        *self.current_identity.lock().unwrap() = identity;
        Box::pin(async move { tokens_result.map_err(TokenFailure::from) })
    }

    fn refresh<'a>(
        &'a self,
        refresh_token: &'a str,
    ) -> BoxFuture<'a, Result<TokenSet, TokenError>> {
        self.refresh_calls
            .lock()
            .unwrap()
            .push(refresh_token.to_string());
        let result = self
            .refresh_responses
            .lock()
            .unwrap()
            .iter()
            .find(|(token, _)| token == refresh_token)
            .map(|(_, response)| response.clone())
            .unwrap_or(Err(TokenError::InvalidGrant));
        Box::pin(async move { result })
    }

    fn user_identity<'a>(
        &'a self,
        _access_token: &'a str,
    ) -> BoxFuture<'a, Result<UserIdentity, TokenFailure>> {
        let result = self.current_identity.lock().unwrap().clone();
        Box::pin(async move { result.map_err(TokenFailure::from) })
    }
}

fn oauth_record(id: &str, subject: &str, email: &str, version: i64) -> AccountRecord {
    let mut record = sample_account(id);
    record.kind = "gmail".into();
    record.email = email.to_string();
    record.auth_kind = AuthKind::Oauth2;
    record.oauth_provider = Some(OAuthProvider::Google);
    record.oauth_subject = Some(subject.to_string());
    record.oauth_secret_ref = Some(oauth_secret_ref(id, version));
    record.oauth_secret_version = Some(version);
    record.oauth_status = OAuthStatus::Active;
    record
}

fn oauth_account_service(env: &TempEnv, secrets: Arc<dyn SecretStore>) -> AccountService {
    AccountService::new(
        Arc::new(FakeProbe::returning(default_folders())),
        secrets,
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
    )
}

fn tokens(access: &str, refresh: Option<&str>, expires_at: Option<i64>) -> TokenSet {
    TokenSet {
        access_token: access.to_string(),
        refresh_token: refresh.map(str::to_string),
        granted_scopes: None,
        expires_at,
    }
}

async fn wait_until_version(repo: &AccountRepo, id: &str, version: i64) {
    for _ in 0..200 {
        if repo
            .get(id)
            .await
            .unwrap()
            .is_some_and(|record| record.oauth_secret_version == Some(version))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("версия секрета не стала {version}");
}

#[tokio::test]
async fn explicit_refresh_scope_loss_revokes_confirmed_write_mode() {
    use rustmail_core::domain::account::GmailPermission;
    let env = TempEnv::new("gmail-scope-loss").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let mut record = oauth_record("gmail-scope-loss", "sub", "owner@example.com", 1);
    record.kind = "gmail".into();
    repo.create(&record).await.unwrap();
    repo.set_gmail_permission(&record.id, GmailPermission::ReadWrite)
        .await
        .unwrap();
    secrets.insert(&oauth_secret_ref(&record.id, 1), "refresh-current");
    let mut refreshed = tokens(
        "access-read",
        None,
        Some(rustmail_core::services::oauth::now_unix() + 3600),
    );
    refreshed.granted_scopes = Some(vec!["https://www.googleapis.com/auth/gmail.readonly".into()]);
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-current".into(),
        Ok(refreshed),
    )]));
    let manager = TokenManager::new(backend, secrets, repo.clone());
    manager
        .access_token(
            &record.id,
            rustmail_core::services::oauth::token_manager::Resource::Gmail,
        )
        .await
        .unwrap();
    assert_eq!(
        repo.gmail_permission(&record.id).await.unwrap(),
        GmailPermission::Unknown
    );
    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_rotation_serializes_two_concurrent_requests() {
    let env = TempEnv::new("oauth-rot-concurrent").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-1";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    secrets.insert(&v1, "refresh-1");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-1".into(),
        Ok(tokens("access-2", Some("refresh-2"), Some(now + 3600))),
    )]));
    let tm = Arc::new(TokenManager::new(
        backend.clone(),
        secrets.clone(),
        repo.clone(),
    ));

    let first = tokio::spawn({
        let tm = tm.clone();
        let id = id.to_string();
        async move {
            tm.access_token(
                &id,
                rustmail_core::services::oauth::token_manager::Resource::Gmail,
            )
            .await
        }
    });
    let second = tokio::spawn({
        let tm = tm.clone();
        let id = id.to_string();
        async move {
            tm.access_token(
                &id,
                rustmail_core::services::oauth::token_manager::Resource::Gmail,
            )
            .await
        }
    });
    assert_eq!(first.await.unwrap().unwrap(), "access-2");
    assert_eq!(second.await.unwrap().unwrap(), "access-2");
    assert_eq!(backend.refresh_calls(), vec!["refresh-1".to_string()]);
    let record = repo.get(id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(2));
    assert_eq!(
        record.oauth_secret_ref.as_deref(),
        Some(oauth_secret_ref(id, 2).as_str())
    );
    assert_eq!(
        secrets.peek(&oauth_secret_ref(id, 2)).as_deref(),
        Some("refresh-2")
    );
    assert_eq!(secrets.peek(&v1), None);
    assert!(secrets.deleted().contains(&v1));
    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_rotation_finishes_after_caller_is_cancelled() {
    let env = TempEnv::new("oauth-rot-cancel").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-cancel";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    let v2 = oauth_secret_ref(id, 2);
    secrets.insert(&v1, "refresh-1");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-1".into(),
        Ok(tokens("access-2", Some("refresh-2"), Some(now + 3600))),
    )]));
    let tm = Arc::new(TokenManager::new(
        backend.clone(),
        secrets.clone(),
        repo.clone(),
    ));

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let entered_tx = Mutex::new(Some(entered_tx));
    let hook_v2 = v2.clone();
    secrets.on_set(move |key| {
        if key == hook_v2 {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        }
    });

    let caller = tokio::spawn({
        let tm = tm.clone();
        let id = id.to_string();
        async move {
            tm.access_token(
                &id,
                rustmail_core::services::oauth::token_manager::Resource::Gmail,
            )
            .await
        }
    });
    entered_rx.await.unwrap();
    caller.abort();
    let _ = caller.await;
    release_tx.send(()).unwrap();

    wait_until_version(&repo, id, 2).await;
    assert_eq!(secrets.peek(&v2).as_deref(), Some("refresh-2"));
    assert_eq!(secrets.peek(&v1), None);
    assert!(secrets.deleted().contains(&v1));

    let cached = tm
        .access_token(
            id,
            rustmail_core::services::oauth::token_manager::Resource::Gmail,
        )
        .await
        .unwrap();
    assert_eq!(cached, "access-2");
    assert_eq!(backend.refresh_calls().len(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_rotation_set_failure_keeps_old_secret() {
    let env = TempEnv::new("oauth-rot-set-fail").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-setfail";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    let v2 = oauth_secret_ref(id, 2);
    secrets.insert(&v1, "refresh-1");
    secrets.fail_set(&v2);
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-1".into(),
        Ok(tokens("access-2", Some("refresh-2"), Some(now - 10))),
    )]));
    let tm = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());

    let err = tm
        .access_token(
            id,
            rustmail_core::services::oauth::token_manager::Resource::Gmail,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::Storage)),
        "{err:?}"
    );
    let record = repo.get(id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(1));
    assert_eq!(secrets.peek(&v1).as_deref(), Some("refresh-1"));
    assert_eq!(secrets.peek(&v2), None);
    assert!(!secrets.deleted().contains(&v1));

    // После восстановления SecretStore ротация проходит повторно.
    secrets.clear_fail_set();
    assert_eq!(
        tm.access_token(
            id,
            rustmail_core::services::oauth::token_manager::Resource::Gmail
        )
        .await
        .unwrap(),
        "access-2"
    );
    let record = repo.get(id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(2));
    assert_eq!(secrets.peek(&v2).as_deref(), Some("refresh-2"));
    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_rotation_saves_secret_before_cas_and_keeps_winner_secret() {
    let env = TempEnv::new("oauth-rot-cas").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-cas";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    let v2 = oauth_secret_ref(id, 2);
    secrets.insert(&v1, "refresh-1");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![
        (
            "refresh-1".into(),
            Ok(tokens("access-2", Some("refresh-2"), Some(now - 10))),
        ),
        (
            "winner-refresh-2".into(),
            Ok(tokens("access-winner", None, Some(now + 3600))),
        ),
    ]));
    let tm = Arc::new(TokenManager::new(
        backend.clone(),
        secrets.clone(),
        repo.clone(),
    ));

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let entered_tx = Mutex::new(Some(entered_tx));
    let hook_v2 = v2.clone();
    secrets.on_set(move |key| {
        if key == hook_v2 {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        }
    });

    let caller = tokio::spawn({
        let tm = tm.clone();
        let id = id.to_string();
        async move {
            tm.access_token(
                &id,
                rustmail_core::services::oauth::token_manager::Resource::Gmail,
            )
            .await
        }
    });
    entered_rx.await.unwrap();
    // Новый refresh token уже записан в SecretStore, а БД ещё указывает на v1:
    // публикация ссылки происходит только после сохранения секрета.
    assert_eq!(secrets.peek(&v2).as_deref(), Some("refresh-2"));
    assert_eq!(
        repo.get(id).await.unwrap().unwrap().oauth_secret_version,
        Some(1)
    );
    // Другой писатель выигрывает гонку за ту же версию v2 со своим секретом.
    secrets.insert(&v2, "winner-refresh-2");
    assert!(repo.switch_oauth_secret(id, &v1, 1, &v2, 2).await.unwrap());
    secrets.delete(&v1).unwrap();
    release_tx.send(()).unwrap();

    let err = caller.await.unwrap().unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::Storage)),
        "{err:?}"
    );
    // Проигравший CAS не удаляет ключ, на который уже ссылается аккаунт.
    assert_eq!(secrets.peek(&v2).as_deref(), Some("winner-refresh-2"));
    let ok = tm
        .access_token(
            id,
            rustmail_core::services::oauth::token_manager::Resource::Gmail,
        )
        .await
        .unwrap();
    assert_eq!(ok, "access-winner");
    env.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_rotation_discards_new_secret_when_account_deleted_mid_rotation() {
    let env = TempEnv::new("oauth-rot-delete").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-del";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    let v2 = oauth_secret_ref(id, 2);
    secrets.insert(&v1, "refresh-1");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-1".into(),
        Ok(tokens("access-2", Some("refresh-2"), Some(now + 3600))),
    )]));
    let tm = Arc::new(TokenManager::new(
        backend.clone(),
        secrets.clone(),
        repo.clone(),
    ));

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let entered_tx = Mutex::new(Some(entered_tx));
    let hook_v2 = v2.clone();
    secrets.on_set(move |key| {
        if key == hook_v2 {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        }
    });

    let caller = tokio::spawn({
        let tm = tm.clone();
        let id = id.to_string();
        async move {
            tm.access_token(
                &id,
                rustmail_core::services::oauth::token_manager::Resource::Gmail,
            )
            .await
        }
    });
    entered_rx.await.unwrap();
    let service = oauth_account_service(&env, secrets.clone());
    service.delete_account(id).await.unwrap();
    assert!(repo.get(id).await.unwrap().is_none());
    assert_eq!(secrets.peek(&v1), None);
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());
    release_tx.send(()).unwrap();

    let err = caller.await.unwrap().unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)), "{err:?}");
    assert_eq!(secrets.peek(&v2), None);
    assert!(secrets.keys().is_empty(), "{:?}", secrets.keys());
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_after_rotation_uses_new_token_not_old() {
    let env = TempEnv::new("oauth-rot-next").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-rot-next";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    secrets.insert(&v1, "refresh-1");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![
        (
            "refresh-1".into(),
            Ok(tokens("access-2", Some("refresh-2"), Some(now - 60))),
        ),
        (
            "refresh-2".into(),
            Ok(tokens("access-3", None, Some(now + 3600))),
        ),
    ]));
    let tm = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());
    let resource = rustmail_core::services::oauth::token_manager::Resource::Gmail;
    assert_eq!(tm.access_token(id, resource).await.unwrap(), "access-2");
    assert_eq!(tm.access_token(id, resource).await.unwrap(), "access-3");
    assert_eq!(
        backend.refresh_calls(),
        vec!["refresh-1".to_string(), "refresh-2".to_string()]
    );
    assert_eq!(
        backend
            .refresh_calls()
            .iter()
            .filter(|token| *token == "refresh-1")
            .count(),
        1
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_secret_queue_retries_after_credential_manager_failure_and_restart() {
    let env = TempEnv::new("oauth-queue-retry").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-queue-1";
    repo.create(&oauth_record(id, "sub-1", "u@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let v1 = oauth_secret_ref(id, 1);
    secrets.insert(&v1, "refresh-1");
    let other = oauth_record("acc-queue-other", "sub-2", "o@example.com", 1);
    repo.create(&other).await.unwrap();
    let other_key = oauth_secret_ref(&other.id, 1);
    secrets.insert(&other_key, "refresh-other");

    secrets.fail_delete(&v1);
    let service = oauth_account_service(&env, secrets.clone());
    service.delete_account(id).await.unwrap();
    assert!(repo.get(id).await.unwrap().is_none());
    assert_eq!(secrets.peek(&v1).as_deref(), Some("refresh-1"));
    assert_eq!(
        repo.pending_secret_deletions().await.unwrap(),
        vec![(v1.clone(), id.to_string())]
    );

    // Ошибка Credential Manager: запись остаётся в очереди для повтора.
    assert_eq!(service.retry_pending_secret_deletions().await.unwrap(), 0);
    assert_eq!(secrets.peek(&v1).as_deref(), Some("refresh-1"));
    assert_eq!(repo.pending_secret_deletions().await.unwrap().len(), 1);

    // Перезапуск приложения: новый экземпляр сервиса видит ту же очередь.
    secrets.clear_fail_delete();
    let restarted = oauth_account_service(&env, secrets.clone());
    assert_eq!(restarted.retry_pending_secret_deletions().await.unwrap(), 1);
    assert_eq!(secrets.peek(&v1), None);
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());
    // Повторная обработка очереди идемпотентна и не трогает чужие секреты.
    assert_eq!(restarted.retry_pending_secret_deletions().await.unwrap(), 0);
    assert_eq!(secrets.peek(&other_key).as_deref(), Some("refresh-other"));
    let err = restarted.delete_account(id).await.unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)), "{err:?}");
    assert_eq!(secrets.peek(&other_key).as_deref(), Some("refresh-other"));
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_secret_queue_rejects_foreign_and_unknown_keys() {
    let env = TempEnv::new("oauth-queue-forged").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let a = oauth_record("acc-a", "sub-a", "a@example.com", 1);
    let c = oauth_record("acc-c", "sub-c", "c@example.com", 1);
    let password = sample_account("acc-password");
    repo.create(&a).await.unwrap();
    repo.create(&c).await.unwrap();
    repo.create(&password).await.unwrap();
    let a_key = oauth_secret_ref(&a.id, 1);
    let c_key = oauth_secret_ref(&c.id, 1);
    let password_key = password.secret_ref.clone();
    secrets.insert(&a_key, "refresh-a");
    secrets.insert(&c_key, "refresh-c");
    secrets.insert(&password_key, "password-secret");

    // Поддельные/некорректные записи очереди с account_id = acc-a.
    repo.enqueue_secret_deletion(&password_key, &a.id, 1)
        .await
        .unwrap();
    repo.enqueue_secret_deletion(&c_key, &a.id, 2)
        .await
        .unwrap();
    repo.enqueue_secret_deletion("rustmail:acc-a", &a.id, 3)
        .await
        .unwrap();
    repo.enqueue_secret_deletion("rustmail-oauth:acc-a:v0", &a.id, 4)
        .await
        .unwrap();
    repo.enqueue_secret_deletion("rustmail-oauth:acc-a:v01", &a.id, 5)
        .await
        .unwrap();
    // Единственная корректная запись — ключ OAuth-секрета самого acc-a.
    repo.enqueue_secret_deletion(&a_key, &a.id, 6)
        .await
        .unwrap();

    let service = oauth_account_service(&env, secrets.clone());
    assert_eq!(service.retry_pending_secret_deletions().await.unwrap(), 1);
    assert_eq!(secrets.peek(&a_key), None);
    assert_eq!(secrets.peek(&c_key).as_deref(), Some("refresh-c"));
    assert_eq!(
        secrets.peek(&password_key).as_deref(),
        Some("password-secret")
    );
    assert_eq!(repo.pending_secret_deletions().await.unwrap().len(), 5);
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_delete_rejects_foreign_secret_ref_and_rolls_back() {
    let env = TempEnv::new("oauth-delete-forged").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let mut a = oauth_record("acc-forged", "sub-f", "f@example.com", 1);
    let victim_key = oauth_secret_ref("acc-victim", 1);
    a.oauth_secret_ref = Some(victim_key.clone());
    repo.create(&a).await.unwrap();
    secrets.insert(&victim_key, "victim-refresh");

    let service = oauth_account_service(&env, secrets.clone());
    let err = service.delete_account(&a.id).await.unwrap_err();
    assert!(matches!(err, CoreError::Integrity(_)), "{err:?}");
    assert!(repo.get(&a.id).await.unwrap().is_some());
    assert_eq!(secrets.peek(&victim_key).as_deref(), Some("victim-refresh"));
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());

    // Защита на уровне репозитория: чужой/некорректный ключ откатывает удаление.
    secrets.insert(&oauth_secret_ref(&a.id, 1), "own-refresh");
    let err = repo
        .delete_with_secret_tombstone(&a.id, 1)
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Integrity(_)), "{err:?}");
    assert!(repo.get(&a.id).await.unwrap().is_some());
    assert_eq!(secrets.peek(&victim_key).as_deref(), Some("victim-refresh"));
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());
    env.cleanup().await;
}

async fn send_callback(redirect_uri: &str, query: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let authority = redirect_uri
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let mut stream = tokio::net::TcpStream::connect(&authority).await.unwrap();
    let request =
        format!("GET /callback?{query} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
}

async fn flow_service(
    env: &TempEnv,
    secrets: Arc<dyn SecretStore>,
    backend: Arc<FakeOAuthBackend>,
) -> Arc<OAuthService<FakeOAuthBackend>> {
    Arc::new(OAuthService::new(
        backend,
        AccountRepo::new(env.pool.clone()),
        secrets,
    ))
}

fn exchange_ok(access: &str, refresh: &str, identity: UserIdentity) -> FakeExchange {
    (
        Ok(tokens(
            access,
            Some(refresh),
            Some(rustmail_core::services::oauth::now_unix() + 3600),
        )),
        Ok(identity),
    )
}

#[tokio::test]
async fn oauth_flow_without_client_id_is_not_configured_before_listener_starts() {
    let env = TempEnv::new("oauth-flow-no-client-id").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let mut backend = FakeOAuthBackend::with_exchanges(vec![exchange_ok(
        "access-never",
        "refresh-never",
        UserIdentity {
            subject: "sub-never".into(),
            email: "never@example.com".into(),
        },
    )]);
    backend.client_id = "";
    let service = flow_service(&env, secrets.clone(), Arc::new(backend)).await;
    let err = service.begin_gmail().await.expect_err("must fail");
    assert!(matches!(err, CoreError::OAuth(OAuthError::NotConfigured)));
    assert_eq!(
        err.to_string(),
        "ошибка OAuth: OAuth не настроен: не задан client_id"
    );
    assert!(AccountRepo::new(env.pool.clone())
        .list()
        .await
        .unwrap()
        .is_empty());
    assert!(secrets.keys().is_empty());
}

#[tokio::test]
async fn oauth_flow_authorization_url_uses_backend_client_id_pkce_s256_and_state() {
    let env = TempEnv::new("oauth-flow-auth-url").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![exchange_ok(
        "access-url",
        "refresh-url",
        UserIdentity {
            subject: "sub-url".into(),
            email: "url@example.com".into(),
        },
    )]));
    let service = flow_service(&env, secrets, backend).await;
    let connect = service.begin_gmail().await.unwrap();
    let start = &connect.start;
    let url = url::Url::parse(&start.authorization_url).unwrap();
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(
        params.get("client_id").map(|v| v.as_ref()),
        Some(TEST_GOOGLE_CLIENT_ID)
    );
    assert_eq!(
        params.get("code_challenge_method").map(|v| v.as_ref()),
        Some("S256")
    );
    assert!(params.get("code_challenge").is_some_and(|v| !v.is_empty()));
    assert!(params.get("state").is_some_and(|v| !v.is_empty()));
    assert_eq!(
        params.get("state").map(|v| v.as_ref()),
        Some(start.csrf_state.as_str())
    );
    assert_eq!(
        params.get("redirect_uri").map(|v| v.as_ref()),
        Some(connect.redirect_uri.as_str())
    );
    assert_eq!(
        params.get("access_type").map(|v| v.as_ref()),
        Some("offline")
    );
    assert_eq!(
        params.get("prompt").map(|v| v.as_ref()),
        Some("select_account consent")
    );
    let scopes: Vec<&str> = params
        .get("scope")
        .map(|v| v.split(' ').collect())
        .unwrap_or_default();
    assert_eq!(
        scopes,
        vec![
            "openid",
            "email",
            "profile",
            "https://www.googleapis.com/auth/gmail.readonly"
        ]
    );
    assert!(!scopes.iter().any(|scope| scope.contains("gmail.modify")));
    assert!(!params.contains_key("client_secret"));
    let debug = format!("{connect:?}");
    assert!(!debug.contains(&start.pkce_verifier));
    assert!(!debug.contains(&start.csrf_state));
}

#[tokio::test]
async fn oauth_flow_identifies_account_by_oidc_sub_and_relinks_on_email_change() {
    let env = TempEnv::new("oauth-flow-sub").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_ok(
            "access-1",
            "refresh-1",
            UserIdentity {
                subject: "109876543210".into(),
                email: "first@example.com".into(),
            },
        ),
        exchange_ok(
            "access-2",
            "refresh-2",
            UserIdentity {
                subject: "109876543210".into(),
                email: "renamed@example.com".into(),
            },
        ),
        (
            Ok(tokens(
                "access-3",
                None,
                Some(rustmail_core::services::oauth::now_unix() + 3600),
            )),
            Ok(UserIdentity {
                subject: "109876543210".into(),
                email: "renamed@example.com".into(),
            }),
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;

    let start = service.begin_gmail().await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.finish_gmail(start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("code=code-1&state={state}")).await;
    let connected = task.await.unwrap().unwrap();
    assert_eq!(connected.email, "first@example.com");
    assert_eq!(
        secrets
            .peek(&oauth_secret_ref(&connected.account_id, 1))
            .as_deref(),
        Some("refresh-1")
    );

    // Повторный вход тем же Google-аккаунтом после смены email: аккаунт тот
    // же (идентификатор — sub), email обновляется, refresh token ротируется.
    let start = service.begin_gmail().await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.finish_gmail(start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("code=code-2&state={state}")).await;
    let reconnected = task.await.unwrap().unwrap();
    assert_eq!(reconnected.account_id, connected.account_id);
    assert_eq!(reconnected.email, "renamed@example.com");

    let repo = AccountRepo::new(env.pool.clone());
    assert_eq!(repo.list().await.unwrap().len(), 1);
    let record = repo.get(&connected.account_id).await.unwrap().unwrap();
    assert_eq!(record.oauth_subject.as_deref(), Some("109876543210"));
    assert_eq!(record.email, "renamed@example.com");
    assert_eq!(record.oauth_secret_version, Some(2));
    assert_eq!(
        secrets
            .peek(&oauth_secret_ref(&connected.account_id, 2))
            .as_deref(),
        Some("refresh-2")
    );
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&connected.account_id, 1)),
        None
    );

    // Повторное согласие может не вернуть новый refresh token: старый
    // действующий секрет и его версия должны сохраниться.
    let start = service
        .begin_gmail_consent(&connected.account_id)
        .await
        .unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let account_id = connected.account_id.clone();
    let task = tokio::spawn({
        let service = service.clone();
        async move {
            service
                .finish_gmail_reauth(&account_id, start, cancel_rx)
                .await
        }
    });
    send_callback(&redirect, &format!("code=code-3&state={state}")).await;
    assert_eq!(
        task.await.unwrap().unwrap().account_id,
        connected.account_id
    );
    let record = repo.get(&connected.account_id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(2));
    assert_eq!(
        secrets
            .peek(&oauth_secret_ref(&connected.account_id, 2))
            .as_deref(),
        Some("refresh-2")
    );
    env.cleanup().await;
}

#[tokio::test]
async fn gmail_write_consent_persists_only_confirmed_scope() {
    use rustmail_core::domain::account::GmailPermission;
    let env = TempEnv::new("gmail-write-consent").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let mut existing = oauth_record("gmail-write", "owner-sub", "owner@example.com", 1);
    existing.kind = "gmail".into();
    repo.create(&existing).await.unwrap();
    let v1 = oauth_secret_ref(&existing.id, 1);
    secrets.set(&v1, "refresh-old").unwrap();
    repo.set_gmail_permission(&existing.id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    let identity = UserIdentity {
        subject: "owner-sub".into(),
        email: "owner@example.com".into(),
    };
    let full_scopes = vec![
        "openid".into(),
        "email".into(),
        "profile".into(),
        "https://www.googleapis.com/auth/gmail.modify".into(),
    ];
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        (
            Ok(TokenSet {
                access_token: "access-no-scopes".into(),
                refresh_token: Some("refresh-ignored".into()),
                granted_scopes: None,
                expires_at: None,
            }),
            Ok(identity.clone()),
        ),
        (
            Ok(TokenSet {
                access_token: "access-write".into(),
                refresh_token: Some("refresh-new".into()),
                granted_scopes: Some(full_scopes.clone()),
                expires_at: None,
            }),
            Ok(identity.clone()),
        ),
        (
            Ok(TokenSet {
                access_token: "access-incomplete".into(),
                refresh_token: Some("refresh-ignored".into()),
                granted_scopes: Some(vec!["openid".into(), "email".into(), "profile".into()]),
                expires_at: None,
            }),
            Ok(identity.clone()),
        ),
        (
            Ok(TokenSet {
                access_token: "access-no-refresh".into(),
                refresh_token: None,
                granted_scopes: Some(full_scopes),
                expires_at: None,
            }),
            Ok(identity),
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;
    for (index, expected) in [
        Some(OAuthError::GmailWriteScopeRequired),
        None,
        Some(OAuthError::GmailWriteScopeRequired),
        Some(OAuthError::GmailWriteRefreshRequired),
    ]
    .into_iter()
    .enumerate()
    {
        let start = service
            .begin_gmail_write_consent(&existing.id)
            .await
            .unwrap();
        let redirect = start.redirect_uri.clone();
        let state = start.start.csrf_state.clone();
        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        let id = existing.id.clone();
        let runner = tokio::spawn({
            let service = service.clone();
            async move { service.finish_gmail_reauth(&id, start, cancel_rx).await }
        });
        send_callback(&redirect, &format!("code=write-{index}&state={state}")).await;
        let result = runner.await.unwrap();
        match expected {
            None => assert_eq!(result.unwrap().account_id, existing.id),
            Some(error) => assert!(
                matches!(result, Err(CoreError::OAuth(actual)) if actual.code() == error.code())
            ),
        }
        assert_eq!(
            repo.gmail_permission(&existing.id).await.unwrap(),
            if index == 0 {
                GmailPermission::ReadOnly
            } else {
                GmailPermission::ReadWrite
            }
        );
        assert_eq!(
            repo.get(&existing.id)
                .await
                .unwrap()
                .unwrap()
                .oauth_secret_version,
            Some(if index == 0 { 1 } else { 2 })
        );
    }
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&existing.id, 2)).as_deref(),
        Some("refresh-new")
    );
    let reopened = rustmail_core::db::open_and_migrate(&env.dir.join("rustmail.db"))
        .await
        .unwrap();
    assert_eq!(
        AccountRepo::new(reopened.clone())
            .gmail_permission(&existing.id)
            .await
            .unwrap(),
        GmailPermission::ReadWrite
    );
    reopened.close().await;
    sqlx::query("CREATE TRIGGER block_gmail_permission BEFORE UPDATE ON gmail_permissions BEGIN SELECT RAISE(ABORT, 'blocked'); END")
        .execute(&env.pool)
        .await
        .unwrap();
    assert!(repo
        .switch_oauth_secret_with_permission(
            &existing.id,
            &oauth_secret_ref(&existing.id, 2),
            2,
            &oauth_secret_ref(&existing.id, 3),
            3,
            GmailPermission::ReadWrite,
        )
        .await
        .is_err());
    assert_eq!(
        repo.get(&existing.id)
            .await
            .unwrap()
            .unwrap()
            .oauth_secret_version,
        Some(2)
    );
    assert_eq!(
        repo.gmail_permission(&existing.id).await.unwrap(),
        GmailPermission::ReadWrite
    );
    env.cleanup().await;
}

async fn login_via_flow(
    service: &Arc<OAuthService<FakeOAuthBackend>>,
    code: &str,
) -> rustmail_core::CoreResult<(String, String)> {
    let start = service.begin_gmail().await?;
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.finish_gmail(start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("code={code}&state={state}")).await;
    let connected = task.await.unwrap()?;
    Ok((connected.account_id, connected.email))
}

#[tokio::test]
async fn oauth_flow_connects_multiple_google_accounts_and_reconnect_keeps_single_record() {
    let env = TempEnv::new("oauth-flow-multi").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_ok(
            "access-a1",
            "refresh-a1",
            UserIdentity {
                subject: "sub-a".into(),
                email: "a@example.com".into(),
            },
        ),
        exchange_ok(
            "access-b1",
            "refresh-b1",
            UserIdentity {
                subject: "sub-b".into(),
                email: "b@example.com".into(),
            },
        ),
        exchange_ok(
            "access-a2",
            "refresh-a2",
            UserIdentity {
                subject: "sub-a".into(),
                email: "a@example.com".into(),
            },
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;

    let (id_a, email_a) = login_via_flow(&service, "code-a1").await.unwrap();
    assert_eq!(email_a, "a@example.com");
    let (id_b, email_b) = login_via_flow(&service, "code-b1").await.unwrap();
    assert_eq!(email_b, "b@example.com");
    assert_ne!(id_a, id_b);

    let repo = AccountRepo::new(env.pool.clone());
    let records = repo.list().await.unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.iter().any(|r| r.id == id_a
        && r.oauth_subject.as_deref() == Some("sub-a")
        && r.email == "a@example.com"));
    assert!(records.iter().any(|r| r.id == id_b
        && r.oauth_subject.as_deref() == Some("sub-b")
        && r.email == "b@example.com"));
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_a, 1)).as_deref(),
        Some("refresh-a1")
    );
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_b, 1)).as_deref(),
        Some("refresh-b1")
    );

    // Повторное подключение уже привязанного sub: та же запись, без дубликата;
    // второй аккаунт и его токены не затронуты.
    repo.set_gmail_permission(&id_a, GmailPermission::ReadWrite)
        .await
        .unwrap();
    let (id_a_again, _) = login_via_flow(&service, "code-a2").await.unwrap();
    assert_eq!(id_a_again, id_a);
    // Повторное подключение запрашивает gmail.readonly; при отсутствии поля
    // scope выдан ровно запрошенный набор, поэтому подтверждение write снимается
    // до ReadOnly, а не сохраняется и не повышается.
    assert_eq!(
        repo.gmail_permission(&id_a).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(
        repo.gmail_permission(&id_b).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(repo.list().await.unwrap().len(), 2);
    let a = repo.get(&id_a).await.unwrap().unwrap();
    assert_eq!(a.oauth_secret_version, Some(2));
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_a, 2)).as_deref(),
        Some("refresh-a2")
    );
    assert_eq!(secrets.peek(&oauth_secret_ref(&id_a, 1)), None);
    let b = repo.get(&id_b).await.unwrap().unwrap();
    assert_eq!(b.oauth_secret_version, Some(1));
    assert_eq!(b.email, "b@example.com");
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_b, 1)).as_deref(),
        Some("refresh-b1")
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_flow_failed_new_account_insert_leaves_existing_account_untouched() {
    let env = TempEnv::new("oauth-flow-email-conflict").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let existing = sample_account("acc-pass");
    repo.create(&existing).await.unwrap();
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![exchange_ok(
        "access-conflict",
        "refresh-conflict",
        UserIdentity {
            subject: "sub-google-new".into(),
            email: existing.email.clone(),
        },
    )]));
    let service = flow_service(&env, secrets.clone(), backend).await;

    let start = service.begin_gmail().await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.finish_gmail(start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("code=code-conflict&state={state}")).await;
    let err = task.await.unwrap().unwrap_err();
    assert!(matches!(err, CoreError::Integrity(_)), "{err:?}");

    // Конфликт по email существующего парольного аккаунта: аккаунт не создан,
    // существующая запись не изменена, сиротский секрет удалён и не в очереди.
    let records = repo.list().await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, existing.id);
    assert_eq!(records[0].auth_kind, AuthKind::Password);
    assert_eq!(records[0].oauth_subject, None);
    assert!(secrets.keys().is_empty());
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_flow_denied_and_reauth_subject_mismatch_leave_account_untouched() {
    let env = TempEnv::new("oauth-flow-guard").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let existing = oauth_record("acc-existing", "sub-owner", "owner@example.com", 1);
    repo.create(&existing).await.unwrap();
    let v1 = oauth_secret_ref(&existing.id, 1);
    secrets.insert(&v1, "refresh-owner");
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![exchange_ok(
        "access-x",
        "refresh-intruder",
        UserIdentity {
            subject: "sub-intruder".into(),
            email: "owner@example.com".into(),
        },
    )]));
    let service = flow_service(&env, secrets.clone(), backend).await;

    // Отказ пользователя: аккаунт не создаётся.
    let start = service.begin_gmail().await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.finish_gmail(start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("error=access_denied&state={state}")).await;
    let err = task.await.unwrap().unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::Denied)),
        "{err:?}"
    );
    assert_eq!(repo.list().await.unwrap().len(), 1);

    // Переавторизация чужим Google-аккаунтом с тем же email отклоняется:
    // личность определяется sub, а не email.
    let start = service.begin_gmail_reauth(&existing.id).await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let existing_id = existing.id.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        async move {
            service
                .finish_gmail_reauth(&existing_id, start, cancel_rx)
                .await
        }
    });
    send_callback(&redirect, &format!("code=code-x&state={state}")).await;
    let err = task.await.unwrap().unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::CallbackInvalid)),
        "{err:?}"
    );
    let record = repo.get(&existing.id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(1));
    assert_eq!(record.email, "owner@example.com");
    assert_eq!(secrets.peek(&v1).as_deref(), Some("refresh-owner"));
    assert_eq!(secrets.peek(&oauth_secret_ref(&existing.id, 2)), None);
    assert!(repo.pending_secret_deletions().await.unwrap().is_empty());
    env.cleanup().await;
}

fn exchange_with_scopes(
    access: &str,
    refresh: Option<&str>,
    scopes: Option<&[&str]>,
    subject: &str,
    email: &str,
) -> FakeExchange {
    let mut set = tokens(
        access,
        refresh,
        Some(rustmail_core::services::oauth::now_unix() + 3600),
    );
    set.granted_scopes = scopes.map(|list| list.iter().map(|scope| scope.to_string()).collect());
    (
        Ok(set),
        Ok(UserIdentity {
            subject: subject.into(),
            email: email.into(),
        }),
    )
}

const OIDC_SCOPES: &[&str] = &["openid", "email", "profile"];
const READONLY_SCOPES: &[&str] = &[
    "openid",
    "email",
    "profile",
    "https://www.googleapis.com/auth/gmail.readonly",
];
const MODIFY_SCOPES: &[&str] = &[
    "openid",
    "email",
    "profile",
    "https://www.googleapis.com/auth/gmail.modify",
];
const GMAIL_RESOURCE: rustmail_core::services::oauth::token_manager::Resource =
    rustmail_core::services::oauth::token_manager::Resource::Gmail;

#[tokio::test]
async fn oauth_first_connect_requests_readonly_and_persists_read_only_on_omitted_scope() {
    let env = TempEnv::new("oauth-first-readonly").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-ro1",
            Some("refresh-ro1"),
            None,
            "sub-ro",
            "ro@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend.clone()).await;

    let start = service.begin_gmail().await.unwrap();
    let url = url::Url::parse(&start.start.authorization_url).unwrap();
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    let scopes: Vec<&str> = params
        .get("scope")
        .map(|value| value.split(' ').collect())
        .unwrap_or_default();
    assert_eq!(scopes, READONLY_SCOPES);
    assert!(!scopes.iter().any(|scope| scope.contains("gmail.modify")));
    assert_eq!(
        params.get("include_granted_scopes").map(|v| v.as_ref()),
        Some("true")
    );
    drop(start);

    let (id, email) = login_via_flow(&service, "code-ro1").await.unwrap();
    assert_eq!(email, "ro@example.com");
    let repo = AccountRepo::new(env.pool.clone());
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id, 1)).as_deref(),
        Some("refresh-ro1")
    );
    // Токен, подтвердивший gmail.readonly, кладётся в Resource::Gmail и
    // используется без refresh.
    assert_eq!(
        service
            .tokens()
            .access_token(&id, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-ro1"
    );
    assert!(backend.refresh_calls().is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_first_connect_with_explicit_readonly_grant_persists_read_only() {
    let env = TempEnv::new("oauth-first-readonly-explicit").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-explicit",
            Some("refresh-explicit"),
            Some(READONLY_SCOPES),
            "sub-explicit",
            "explicit@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;
    let (id, _) = login_via_flow(&service, "code-explicit").await.unwrap();
    let repo = AccountRepo::new(env.pool.clone());
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(
        service
            .tokens()
            .access_token(&id, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-explicit"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_first_connect_with_explicit_modify_grant_records_read_write() {
    let env = TempEnv::new("oauth-first-modify-explicit").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-modify",
            Some("refresh-modify"),
            Some(MODIFY_SCOPES),
            "sub-modify",
            "modify@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;
    let (id, _) = login_via_flow(&service, "code-modify").await.unwrap();
    let repo = AccountRepo::new(env.pool.clone());
    // Явно выданный gmail.modify в token response подтверждает write; запрос
    // при этом остаётся read-only.
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::ReadWrite
    );
    assert_eq!(
        service
            .tokens()
            .access_token(&id, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-modify"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_first_connect_with_oidc_only_grant_never_caches_gmail_token() {
    let env = TempEnv::new("oauth-first-oidc-only").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-oidc-only",
            Some("refresh-oidc-only"),
            Some(OIDC_SCOPES),
            "sub-oidc",
            "oidc@example.com",
        ),
        exchange_with_scopes(
            "access-after-consent",
            Some("refresh-after-consent"),
            Some(READONLY_SCOPES),
            "sub-oidc",
            "oidc@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend.clone()).await;
    let (id, _) = login_via_flow(&service, "code-oidc").await.unwrap();
    let repo = AccountRepo::new(env.pool.clone());

    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::Unknown
    );
    // OIDC-only access token не попал в Resource::Gmail: запрос упирается в
    // подтверждение permission ещё до refresh.
    let err = service
        .tokens()
        .access_token(&id, GMAIL_RESOURCE)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::GmailScopeRequired)),
        "{err:?}"
    );
    assert!(backend.refresh_calls().is_empty());

    // Аккаунт и OAuth-секрет сохранены; повторный read-only consent чинит доступ.
    let record = repo.get(&id).await.unwrap().unwrap();
    assert_eq!(record.oauth_status, OAuthStatus::Active);
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id, 1)).as_deref(),
        Some("refresh-oidc-only")
    );

    let start = service.begin_gmail_consent(&id).await.unwrap();
    let redirect = start.redirect_uri.clone();
    let state = start.start.csrf_state.clone();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn({
        let service = service.clone();
        let id = id.clone();
        async move { service.finish_gmail_reauth(&id, start, cancel_rx).await }
    });
    send_callback(&redirect, &format!("code=code-consent&state={state}")).await;
    let connected = task.await.unwrap().unwrap();
    assert_eq!(connected.account_id, id);
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(repo.list().await.unwrap().len(), 1);
    assert_eq!(
        service
            .tokens()
            .access_token(&id, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-after-consent"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_second_google_account_does_not_change_first_permissions_or_secret() {
    let env = TempEnv::new("oauth-second-keeps-first").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-a",
            Some("refresh-a"),
            Some(READONLY_SCOPES),
            "sub-first",
            "first@example.com",
        ),
        exchange_with_scopes(
            "access-b",
            Some("refresh-b"),
            None,
            "sub-second",
            "second@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;
    let repo = AccountRepo::new(env.pool.clone());
    let (id_a, _) = login_via_flow(&service, "code-a").await.unwrap();
    // Первый аккаунт уже прошёл отдельное согласие gmail.modify.
    repo.set_gmail_permission(&id_a, GmailPermission::ReadWrite)
        .await
        .unwrap();
    let a_before = repo.get(&id_a).await.unwrap().unwrap();

    let (id_b, _) = login_via_flow(&service, "code-b").await.unwrap();
    assert_ne!(id_a, id_b);

    let a_after = repo.get(&id_a).await.unwrap().unwrap();
    assert_eq!(
        repo.gmail_permission(&id_a).await.unwrap(),
        GmailPermission::ReadWrite
    );
    assert_eq!(
        repo.gmail_permission(&id_b).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(a_after.oauth_secret_version, a_before.oauth_secret_version);
    assert_eq!(a_after.oauth_secret_ref, a_before.oauth_secret_ref);
    assert_eq!(a_after.updated_at, a_before.updated_at);
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_a, 1)).as_deref(),
        Some("refresh-a")
    );
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id_b, 1)).as_deref(),
        Some("refresh-b")
    );
    assert_eq!(
        service
            .tokens()
            .access_token(&id_a, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-a"
    );
    assert_eq!(
        service
            .tokens()
            .access_token(&id_b, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-b"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn oauth_repeated_authorization_without_refresh_token_keeps_secret() {
    let env = TempEnv::new("oauth-repeat-no-refresh").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let backend = Arc::new(FakeOAuthBackend::with_exchanges(vec![
        exchange_with_scopes(
            "access-v1",
            Some("refresh-v1"),
            Some(READONLY_SCOPES),
            "sub-repeat",
            "repeat@example.com",
        ),
        exchange_with_scopes(
            "access-v2-no-refresh",
            None,
            Some(READONLY_SCOPES),
            "sub-repeat",
            "repeat@example.com",
        ),
        exchange_with_scopes(
            "access-v3-oidc",
            None,
            Some(OIDC_SCOPES),
            "sub-repeat",
            "repeat@example.com",
        ),
    ]));
    let service = flow_service(&env, secrets.clone(), backend).await;
    let repo = AccountRepo::new(env.pool.clone());
    let (id, _) = login_via_flow(&service, "code-v1").await.unwrap();

    // Повторный OAuth без refresh_token: действующий секрет и версия сохранены,
    // permission остаётся подтверждённым.
    let (again, _) = login_via_flow(&service, "code-v2").await.unwrap();
    assert_eq!(again, id);
    let record = repo.get(&id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(1));
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id, 1)).as_deref(),
        Some("refresh-v1")
    );
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(
        service
            .tokens()
            .access_token(&id, GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-v2-no-refresh"
    );

    // Повторный OAuth без Gmail scope снимает подтверждение, но не удаляет
    // аккаунт и секрет.
    let (again, _) = login_via_flow(&service, "code-v3").await.unwrap();
    assert_eq!(again, id);
    let record = repo.get(&id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(1));
    assert_eq!(
        secrets.peek(&oauth_secret_ref(&id, 1)).as_deref(),
        Some("refresh-v1")
    );
    assert_eq!(
        repo.gmail_permission(&id).await.unwrap(),
        GmailPermission::Unknown
    );
    let err = service
        .tokens()
        .access_token(&id, GMAIL_RESOURCE)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::GmailScopeRequired)),
        "{err:?}"
    );
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_with_explicit_readonly_keeps_confirmed_read_only_and_rotates_token() {
    let env = TempEnv::new("oauth-refresh-readonly").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-refresh-ro";
    repo.create(&oauth_record(id, "sub-ro", "ro@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    secrets.insert(&oauth_secret_ref(id, 1), "refresh-ro");
    let mut refreshed = tokens(
        "access-ro-new",
        Some("refresh-ro-next"),
        Some(rustmail_core::services::oauth::now_unix() + 3600),
    );
    refreshed.granted_scopes = Some(vec!["https://www.googleapis.com/auth/gmail.readonly".into()]);
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-ro".into(),
        Ok(refreshed),
    )]));
    let manager = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());

    assert_eq!(
        manager.access_token(id, GMAIL_RESOURCE).await.unwrap(),
        "access-ro-new"
    );
    assert_eq!(
        repo.gmail_permission(id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(backend.refresh_calls(), vec!["refresh-ro".to_string()]);
    let record = repo.get(id).await.unwrap().unwrap();
    assert_eq!(record.oauth_secret_version, Some(2));
    assert_eq!(
        secrets.peek(&oauth_secret_ref(id, 2)).as_deref(),
        Some("refresh-ro-next")
    );
    assert_eq!(
        manager.access_token(id, GMAIL_RESOURCE).await.unwrap(),
        "access-ro-new"
    );
    assert_eq!(backend.refresh_calls().len(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_with_omitted_scope_preserves_confirmed_read_only() {
    let env = TempEnv::new("oauth-refresh-none-scope").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-refresh-none";
    repo.create(&oauth_record(id, "sub-none", "none@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    secrets.insert(&oauth_secret_ref(id, 1), "refresh-none");
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-none".into(),
        Ok(tokens(
            "access-none-scope",
            None,
            Some(rustmail_core::services::oauth::now_unix() + 3600),
        )),
    )]));
    let manager = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());

    assert_eq!(
        manager.access_token(id, GMAIL_RESOURCE).await.unwrap(),
        "access-none-scope"
    );
    assert_eq!(
        repo.gmail_permission(id).await.unwrap(),
        GmailPermission::ReadOnly
    );
    assert_eq!(backend.refresh_calls(), vec!["refresh-none".to_string()]);
    assert_eq!(
        manager.access_token(id, GMAIL_RESOURCE).await.unwrap(),
        "access-none-scope"
    );
    assert_eq!(backend.refresh_calls().len(), 1);
    env.cleanup().await;
}

#[tokio::test]
async fn refresh_with_oidc_only_scope_revokes_permission_and_never_caches_token() {
    let env = TempEnv::new("oauth-refresh-oidc-only").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    let id = "acc-refresh-oidc";
    repo.create(&oauth_record(id, "sub-oidc", "oidc@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission(id, GmailPermission::ReadOnly)
        .await
        .unwrap();
    secrets.insert(&oauth_secret_ref(id, 1), "refresh-oidc");
    let mut oidc_only = tokens(
        "access-oidc-only",
        Some("refresh-oidc-next"),
        Some(rustmail_core::services::oauth::now_unix() + 3600),
    );
    oidc_only.granted_scopes = Some(OIDC_SCOPES.iter().map(|scope| scope.to_string()).collect());
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![(
        "refresh-oidc".into(),
        Ok(oidc_only),
    )]));
    let manager = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());

    let err = manager.access_token(id, GMAIL_RESOURCE).await.unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::GmailScopeRequired)),
        "{err:?}"
    );
    assert_eq!(
        repo.gmail_permission(id).await.unwrap(),
        GmailPermission::Unknown
    );
    // Повторный вызов не делает новый refresh и не отдаёт закэшированный токен.
    let err = manager.access_token(id, GMAIL_RESOURCE).await.unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::GmailScopeRequired)),
        "{err:?}"
    );
    assert_eq!(backend.refresh_calls(), vec!["refresh-oidc".to_string()]);
    env.cleanup().await;
}

#[tokio::test]
async fn access_token_uses_per_account_permission_and_cache() {
    let env = TempEnv::new("oauth-per-account-cache").await;
    let secrets = Arc::new(ControllableSecrets::new());
    let repo = AccountRepo::new(env.pool.clone());
    repo.create(&oauth_record("acc-ro", "sub-a", "a@example.com", 1))
        .await
        .unwrap();
    repo.set_gmail_permission("acc-ro", GmailPermission::ReadOnly)
        .await
        .unwrap();
    repo.create(&oauth_record("acc-unknown", "sub-b", "b@example.com", 1))
        .await
        .unwrap();
    secrets.insert(&oauth_secret_ref("acc-ro", 1), "refresh-a");
    secrets.insert(&oauth_secret_ref("acc-unknown", 1), "refresh-b");
    let now = rustmail_core::services::oauth::now_unix();
    let backend = Arc::new(FakeOAuthBackend::with_refresh(vec![
        (
            "refresh-a".into(),
            Ok(tokens("access-a", None, Some(now + 3600))),
        ),
        (
            "refresh-b".into(),
            Ok({
                let mut set = tokens("access-b", None, Some(now + 3600));
                set.granted_scopes = Some(
                    READONLY_SCOPES
                        .iter()
                        .map(|scope| scope.to_string())
                        .collect(),
                );
                set
            }),
        ),
    ]));
    let manager = TokenManager::new(backend.clone(), secrets.clone(), repo.clone());

    let err = manager
        .access_token("acc-unknown", GMAIL_RESOURCE)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::OAuth(OAuthError::GmailScopeRequired)),
        "{err:?}"
    );
    assert_eq!(
        manager
            .access_token("acc-ro", GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-a"
    );
    assert_eq!(
        manager
            .access_token("acc-ro", GMAIL_RESOURCE)
            .await
            .unwrap(),
        "access-a"
    );
    assert_eq!(backend.refresh_calls(), vec!["refresh-a".to_string()]);
    env.cleanup().await;
}
