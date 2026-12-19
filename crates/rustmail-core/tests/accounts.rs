mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use rustmail_core::adapters::build_mime;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::sqlite::BlobRepo;
use rustmail_core::adapters::sqlite::{AccountRepo, DraftRepo, MailboxRepo, MessageRepo};
use rustmail_core::adapters::MemorySecretStore;
use rustmail_core::domain::draft::{BodyFormat, DraftContent};
use rustmail_core::domain::mailbox::MailboxRole;
use rustmail_core::domain::message::Address;
use rustmail_core::ports::imap::{
    DeleteRequest, FetchFlagsRequest, FetchOutcome, FetchRequest, FetchedMessage, ImapAppend,
    ImapCredentials, ImapEndpoint, ImapFetch, ImapProbe, MoveRequest, RemoteFlags, RemoteMailbox,
    StoreFlagsRequest, StoreSeenRequest,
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
    assert_eq!(record.auth_kind, "password");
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

#[derive(Clone)]
struct DraftAppendFake {
    calls: DraftAppendCalls,
    next_uid: Arc<Mutex<u32>>,
    failure: Option<String>,
    returns_uid: bool,
}

impl DraftAppendFake {
    fn ok() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            next_uid: Arc::new(Mutex::new(10)),
            failure: None,
            returns_uid: true,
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
        if !self.returns_uid {
            return Ok(None);
        }
        let mut uid = self.next_uid.lock().unwrap();
        let current = *uid;
        *uid += 1;
        Ok(Some(current))
    }
}

#[derive(Clone, Default)]
struct DeleteSpy {
    deleted: DeletedCalls,
    fail: bool,
}

#[async_trait]
impl ImapFetch for DeleteSpy {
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
        Arc::new(delete.clone()),
    )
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
async fn draft_sync_without_reported_uid_stays_synced_and_delete_is_best_effort() {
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
    assert_eq!(svc.get(&draft.id).await.unwrap().remote_uid, None);

    // Недоступность серверного удаления не мешает удалить локальный черновик.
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
    failing_svc.delete(&draft.id).await.unwrap();
    assert!(matches!(
        failing_svc.get(&draft.id).await,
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
