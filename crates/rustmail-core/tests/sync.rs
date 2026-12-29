//! Интеграционные проверки синхронизации папки с подменённым IMAP-портом.

mod common;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::{seed_account_mailbox, TempEnv};
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::secrets::MemorySecretStore;
use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRepo, MessageRepo};
use rustmail_core::domain::mailbox::MailboxRole;
use rustmail_core::ports::imap::{
    DeleteRequest, FetchFailure, FetchFlagsRequest, FetchOutcome, FetchRequest, ImapCredentials,
    ImapEndpoint, ImapFetch, ImapProbe, MoveRequest, RemoteFlags, RemoteMailbox, StoreFlagsRequest,
    StoreSeenRequest, UidIndex,
};
use rustmail_core::ports::SecretStore;
use rustmail_core::services::sync::SyncService;
use rustmail_core::CoreResult;

struct FakeState {
    outcome: FetchOutcome,
    /// Ответ FETCH для конкретной папки (remote_key); иначе используется outcome.
    outcomes: HashMap<String, FetchOutcome>,
    /// Список папок, который возвращает LIST.
    remote_mailboxes: Vec<RemoteMailbox>,
    probe_error: Option<String>,
    probe_calls: usize,
    /// Ошибка SELECT/FETCH для конкретной папки (remote_key).
    fetch_errors: HashMap<String, String>,
    range_errors: HashSet<u32>,
    seen_calls: Vec<StoreSeenRequest>,
    seen_errors: HashMap<String, String>,
    seen_many_calls: Vec<StoreFlagsRequest>,
    seen_many_errors: HashMap<String, String>,
    /// Порция STORE падает, если пересекается с этими UID.
    seen_many_fail_uids: HashSet<u32>,
    move_calls: Vec<MoveRequest>,
    move_errors: HashMap<String, String>,
    delete_calls: Vec<DeleteRequest>,
    delete_errors: HashMap<String, String>,
    /// Ответ сервера на `UID FETCH 1:* (UID FLAGS)`.
    remote_flags: Vec<RemoteFlags>,
}

struct FakeFetcher {
    calls: Mutex<Vec<FetchRequest>>,
    state: Mutex<FakeState>,
}

#[async_trait]
impl ImapFetch for FakeFetcher {
    async fn fetch_since(&self, request: FetchRequest) -> CoreResult<FetchOutcome> {
        let last_uid = request.last_uid;
        let known_validity = request.known_uid_validity;
        let uid_range = request.uid_range;
        let reset_batch_size = request.reset_batch_size;
        let remote_key = request.mailbox_remote_key.clone();
        let state = self.state.lock().unwrap();
        if let Some(error) = state.fetch_errors.get(&remote_key) {
            return Err(rustmail_core::CoreError::Connection(error.clone()));
        }
        if request
            .uid_range
            .is_some_and(|(start, _)| state.range_errors.contains(&start))
        {
            return Err(rustmail_core::CoreError::Connection(
                "ошибка порции FETCH".into(),
            ));
        }
        self.calls.lock().unwrap().push(request);
        let mut outcome = state
            .outcomes
            .get(&remote_key)
            .cloned()
            .unwrap_or_else(|| state.outcome.clone());
        let reset = known_validity.is_some_and(|known| known != outcome.uid_validity);
        if let Some((start, end)) = uid_range {
            outcome
                .messages
                .retain(|message| message.uid >= start && message.uid <= end);
        } else if reset {
            outcome
                .messages
                .retain(|message| message.uid <= reset_batch_size);
        } else {
            outcome.messages.retain(|m| match last_uid {
                Some(last) => m.uid > last,
                None => true,
            });
        }
        Ok(outcome)
    }

    async fn fetch_uid_index(&self, request: FetchFlagsRequest) -> CoreResult<UidIndex> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.fetch_errors.get(&request.mailbox_remote_key) {
            return Err(rustmail_core::CoreError::Connection(error.clone()));
        }
        let outcome = state
            .outcomes
            .get(&request.mailbox_remote_key)
            .unwrap_or(&state.outcome);
        Ok(UidIndex {
            uid_validity: outcome.uid_validity,
            uid_next: outcome.uid_next,
            uids: outcome.messages.iter().map(|message| message.uid).collect(),
        })
    }

    async fn mark_seen(&self, request: StoreSeenRequest) -> CoreResult<()> {
        let mut state = self.state.lock().unwrap();
        state.seen_calls.push(request.clone());
        if let Some(error) = state.seen_errors.get(&request.mailbox_remote_key) {
            return Err(rustmail_core::CoreError::Protocol(error.clone()));
        }
        Ok(())
    }

    async fn mark_seen_many(&self, request: StoreFlagsRequest) -> CoreResult<()> {
        let mut state = self.state.lock().unwrap();
        state.seen_many_calls.push(request.clone());
        if let Some(error) = state.seen_many_errors.get(&request.mailbox_remote_key) {
            return Err(rustmail_core::CoreError::Protocol(error.clone()));
        }
        if request
            .uids
            .iter()
            .any(|uid| state.seen_many_fail_uids.contains(uid))
        {
            return Err(rustmail_core::CoreError::Protocol("NO partial".into()));
        }
        Ok(())
    }

    async fn move_messages(&self, request: MoveRequest) -> CoreResult<()> {
        let mut state = self.state.lock().unwrap();
        state.move_calls.push(request.clone());
        if let Some(error) = state.move_errors.get(&request.mailbox_remote_key) {
            return Err(rustmail_core::CoreError::Protocol(error.clone()));
        }
        Ok(())
    }

    async fn fetch_flags(&self, _request: FetchFlagsRequest) -> CoreResult<Vec<RemoteFlags>> {
        Ok(self.state.lock().unwrap().remote_flags.clone())
    }

    async fn delete_messages(&self, request: DeleteRequest) -> CoreResult<()> {
        let mut state = self.state.lock().unwrap();
        state.delete_calls.push(request.clone());
        if let Some(error) = state.delete_errors.get(&request.mailbox_remote_key) {
            return Err(rustmail_core::CoreError::Protocol(error.clone()));
        }
        Ok(())
    }
}

#[async_trait]
impl ImapProbe for FakeFetcher {
    async fn probe(
        &self,
        _endpoint: &ImapEndpoint,
        _credentials: &ImapCredentials,
    ) -> CoreResult<Vec<RemoteMailbox>> {
        let mut state = self.state.lock().unwrap();
        state.probe_calls += 1;
        if let Some(error) = state.probe_error.clone() {
            return Err(rustmail_core::CoreError::Connection(error));
        }
        Ok(state.remote_mailboxes.clone())
    }
}

fn remote_mailbox(remote_key: &str, name: &str, role: MailboxRole) -> RemoteMailbox {
    RemoteMailbox {
        remote_key: remote_key.into(),
        name: name.into(),
        role,
        delimiter: Some("/".into()),
    }
}

fn raw_message(uid: u32) -> Vec<u8> {
    format!(
        concat!(
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>\r\n",
            "Subject: Письмо {uid}\r\n",
            "Message-ID: <m{uid}@example.com>\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
            "<p>Hello <b>{uid}</b></p><script>bad()</script>\r\n",
            "--b\r\nContent-Type: application/octet-stream; name=\"a.bin\"\r\n",
            "Content-Disposition: attachment; filename=\"a.bin\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n--b--\r\n"
        ),
        uid = uid
    )
    .into_bytes()
}

fn message(uid: u32) -> rustmail_core::ports::imap::FetchedMessage {
    rustmail_core::ports::imap::FetchedMessage {
        uid,
        flags: vec!["seen".into()],
        raw: raw_message(uid),
    }
}

fn unread_message(uid: u32) -> rustmail_core::ports::imap::FetchedMessage {
    rustmail_core::ports::imap::FetchedMessage {
        uid,
        flags: Vec::new(),
        raw: raw_message(uid),
    }
}

fn outcome(
    uid_validity: u32,
    uid_next: u32,
    messages: Vec<rustmail_core::ports::imap::FetchedMessage>,
) -> FetchOutcome {
    FetchOutcome {
        uid_validity,
        uid_next,
        messages,
        skipped: 0,
        failures: Vec::new(),
    }
}

fn service(
    env: &TempEnv,
    account: &rustmail_core::adapters::sqlite::AccountRecord,
    fetcher: Arc<FakeFetcher>,
) -> SyncService {
    let blobs = BlobStore::open(env.data_dir()).unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    secrets.set(&account.secret_ref, "fake-password").unwrap();
    SyncService::new(
        fetcher.clone(),
        fetcher,
        secrets,
        blobs,
        AccountRepo::new(env.pool.clone()),
        MailboxRepo::new(env.pool.clone()),
        MessageRepo::new(env.pool.clone()),
    )
}

fn fetcher_with(outcome: FetchOutcome) -> Arc<FakeFetcher> {
    Arc::new(FakeFetcher {
        calls: Mutex::new(Vec::new()),
        state: Mutex::new(FakeState {
            outcome,
            outcomes: HashMap::new(),
            remote_mailboxes: Vec::new(),
            probe_error: None,
            probe_calls: 0,
            fetch_errors: HashMap::new(),
            range_errors: HashSet::new(),
            seen_calls: Vec::new(),
            seen_errors: HashMap::new(),
            seen_many_calls: Vec::new(),
            seen_many_errors: HashMap::new(),
            seen_many_fail_uids: HashSet::new(),
            move_calls: Vec::new(),
            move_errors: HashMap::new(),
            delete_calls: Vec::new(),
            delete_errors: HashMap::new(),
            remote_flags: Vec::new(),
        }),
    })
}

#[tokio::test]
async fn sync_saves_messages_and_is_idempotent() {
    let env = TempEnv::new("sync").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc1").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());

    let first = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(first.stored, 1);
    assert_eq!(first.fetched, 1);
    assert_eq!(first.total_count, 1);

    let repo = MessageRepo::new(env.pool.clone());
    let list = repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap();
    assert_eq!(list.len(), 1);
    let body = repo.get_body(list[0].id).await.unwrap().unwrap();
    let html = body.html_safe.unwrap();
    assert!(html.contains("Hello"));
    assert!(!html.contains("<script"));
    let attachments = repo.attachments_for_message(list[0].id).await.unwrap();
    assert_eq!(attachments.len(), 1);
    let sha = attachments[0].blob_sha256.clone().unwrap();
    let blobs = BlobStore::open(env.data_dir()).unwrap();
    assert!(blobs.exists(&sha).unwrap());
    assert_eq!(blobs.get(&sha).unwrap(), vec![1, 2, 3]);

    let raw_sha = list[0].blob_sha256.clone().unwrap();
    assert_eq!(blobs.get(&raw_sha).unwrap(), raw_message(10));

    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.uid_validity, Some(1));
    assert_eq!(saved.uid_next, Some(11));
    assert_eq!(saved.last_uid, Some(10));

    let second = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(second.stored, 0);
    assert_eq!(second.fetched, 0);
    assert_eq!(
        repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap().len(),
        1
    );

    {
        let calls = fetcher.calls.lock().unwrap();
        assert_eq!(calls[0].last_uid, None);
        assert_eq!(calls[1].last_uid, Some(10));
    }

    env.cleanup().await;
}

#[tokio::test]
async fn empty_folder_sync_does_not_violate_cursor_constraint() {
    let env = TempEnv::new("sync-empty").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-empty").await;
    let fetcher = fetcher_with(outcome(7, 1, Vec::new()));
    let service = service(&env, &account, fetcher);

    let summary = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(summary.fetched, 0);
    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.uid_validity, Some(7));
    assert_eq!(saved.uid_next, Some(1));
    assert_eq!(saved.last_uid, None);

    // Повторная синхронизация пустой папки тоже успешна.
    let again = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(again.fetched, 0);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .last_uid,
        None
    );

    env.cleanup().await;
}

#[tokio::test]
async fn missing_uidnext_from_server_is_stored_as_null() {
    let env = TempEnv::new("sync-no-uidnext").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-nouidnext").await;
    MailboxRepo::new(env.pool.clone())
        .set_uid_validity_only(mailbox.id, Some(3))
        .await
        .unwrap();
    let fetcher = fetcher_with(outcome(3, 0, vec![message(5)]));
    let service = service(&env, &account, fetcher);

    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.uid_validity, Some(3));
    assert_eq!(saved.uid_next, None);
    assert_eq!(saved.last_uid, Some(5));

    env.cleanup().await;
}

#[tokio::test]
async fn uid_validity_change_replaces_local_messages_and_resets_cursor() {
    let env = TempEnv::new("sync-validity").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc2").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();

    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(2, 21, vec![message(20)]);
    }
    let summary = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(summary.deleted, 1);
    assert_eq!(summary.stored, 1);
    let list = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(mailbox.id, 10, 0)
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].remote_uid, Some(20));
    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.uid_validity, Some(2));
    assert_eq!(saved.last_uid, Some(20));

    env.cleanup().await;
}

#[tokio::test]
async fn одинаковый_uid_в_разных_папках_не_смешивает_письма() {
    let env = TempEnv::new("sync-same-uid-two-mailboxes").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-uid-scope").await;
    let other = add_folder(&env, &account, "Other", "custom").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher);
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    service.sync_mailbox(&account.id, other.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let inbox_row = repo
        .find_by_remote_uid(&account.id, inbox.id, 1, 10)
        .await
        .unwrap()
        .unwrap();
    let other_row = repo
        .find_by_remote_uid(&account.id, other.id, 1, 10)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(inbox_row.id, other_row.id);
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    service.sync_mailbox(&account.id, other.id).await.unwrap();
    assert_eq!(repo.count_by_mailbox(inbox.id).await.unwrap().0, 1);
    assert_eq!(repo.count_by_mailbox(other.id).await.unwrap().0, 1);
    repo.delete(inbox_row.id).await.unwrap();
    assert!(repo.get(other_row.id).await.unwrap().is_some());
    assert_eq!(repo.count_by_mailbox(other.id).await.unwrap().0, 1);
    env.cleanup().await;
}

#[tokio::test]
async fn перенос_получает_новый_uid_назначения_без_слияния_с_другим_письмом() {
    let env = TempEnv::new("sync-move-new-uid").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-move-new-uid").await;
    let archive = add_folder(&env, &account, "Archive", "archive").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    service.sync_mailbox(&account.id, archive.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let source = repo
        .find_by_remote_uid(&account.id, inbox.id, 1, 10)
        .await
        .unwrap()
        .unwrap();
    let other = repo
        .find_by_remote_uid(&account.id, archive.id, 1, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        service
            .move_messages(inbox.id, &[source.id], "archive")
            .await
            .unwrap()
            .processed,
        1
    );
    assert!(repo.imap_location(source.id).await.unwrap().is_none());
    let mut moved = message(10);
    moved.uid = 50;
    fetcher
        .state
        .lock()
        .unwrap()
        .outcomes
        .insert("Archive".into(), outcome(1, 51, vec![message(10), moved]));
    service.sync_mailbox(&account.id, archive.id).await.unwrap();
    assert_eq!(
        repo.imap_location(source.id).await.unwrap().unwrap().uid,
        50
    );
    assert_eq!(repo.imap_location(other.id).await.unwrap().unwrap().uid, 10);
    assert_eq!(repo.count_by_mailbox(archive.id).await.unwrap().0, 2);
    env.cleanup().await;
}

#[tokio::test]
async fn ошибка_второй_порции_сохраняет_старое_поколение_и_допускает_повтор() {
    let env = TempEnv::new("sync-validity-page-error").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-page-error").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(2, 33, vec![message(2), message(18)]);
        state.range_errors.insert(18);
    }
    assert!(service.sync_mailbox(&account.id, mailbox.id).await.is_err());
    let staged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM imap_sync_stage")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(staged, 0);
    let protected: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM imap_stage_blobs")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(protected, 0);
    let repo = MessageRepo::new(env.pool.clone());
    assert!(repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 10)
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(1)
    );
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap().0, 1);
    fetcher.state.lock().unwrap().range_errors.clear();
    let retried = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(retried.stored, 2);
    assert_eq!(
        service
            .sync_mailbox(&account.id, mailbox.id)
            .await
            .unwrap()
            .stored,
        0
    );
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap().0, 2);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(2)
    );
    env.cleanup().await;
}

#[tokio::test]
async fn разреженные_uid_не_создают_запрос_на_каждый_пустой_диапазон() {
    let env = TempEnv::new("sync-validity-sparse-uid").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-sparse-uid").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    fetcher.calls.lock().unwrap().clear();
    fetcher.state.lock().unwrap().outcome =
        outcome(2, 1_000_001, vec![message(2), message(1_000_000)]);
    let result = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(result.stored, 2);
    {
        let calls = fetcher.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].uid_range, Some((1_000_000, 1_000_000)));
    }
    env.cleanup().await;
}

#[tokio::test]
async fn ошибка_записи_нового_поколения_откатывает_всю_папку() {
    let env = TempEnv::new("sync-validity-write-error").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-write-error").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    fetcher.state.lock().unwrap().outcome = outcome(2, 12, vec![message(11)]);
    sqlx::query("CREATE TRIGGER fail_new_imap_generation BEFORE INSERT ON message_labels BEGIN SELECT RAISE(ABORT, 'injected'); END")
        .execute(&env.pool).await.unwrap();
    assert!(service.sync_mailbox(&account.id, mailbox.id).await.is_err());
    let repo = MessageRepo::new(env.pool.clone());
    assert!(repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 10)
        .await
        .unwrap()
        .is_some());
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap().0, 1);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(1)
    );
    sqlx::query("DROP TRIGGER fail_new_imap_generation")
        .execute(&env.pool)
        .await
        .unwrap();
    assert_eq!(
        service
            .sync_mailbox(&account.id, mailbox.id)
            .await
            .unwrap()
            .stored,
        1
    );
    env.cleanup().await;
}

#[tokio::test]
async fn отсутствие_uidnext_при_смене_uidvalidity_сохраняет_старую_папку() {
    let env = TempEnv::new("sync-validity-no-uidnext").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-no-next-reset").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    fetcher.state.lock().unwrap().outcome = outcome(2, 0, vec![message(11)]);
    assert!(service.sync_mailbox(&account.id, mailbox.id).await.is_err());
    assert_eq!(
        MessageRepo::new(env.pool.clone())
            .count_by_mailbox(mailbox.id)
            .await
            .unwrap()
            .0,
        1
    );
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(1)
    );
    env.cleanup().await;
}

#[tokio::test]
async fn ошибка_mime_при_смене_uidvalidity_сохраняет_старое_письмо() {
    let env = TempEnv::new("sync-validity-mime-error").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-mime-reset").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let mut invalid = message(11);
    invalid.raw.clear();
    assert!(rustmail_core::adapters::mime::parse_message(&invalid.raw).is_err());
    fetcher.state.lock().unwrap().outcome = outcome(2, 12, vec![invalid]);
    assert!(service.sync_mailbox(&account.id, mailbox.id).await.is_err());
    let repo = MessageRepo::new(env.pool.clone());
    assert!(repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 10)
        .await
        .unwrap()
        .is_some());
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap().0, 1);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(1)
    );
    env.cleanup().await;
}

#[tokio::test]
async fn частичный_fetch_при_смене_uidvalidity_сохраняет_старое_поколение() {
    let env = TempEnv::new("sync-validity-partial-fetch").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-partial-reset").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let mut partial = outcome(2, 12, vec![message(11)]);
    partial.failures.push(FetchFailure {
        uid: 11,
        reason: "ошибка разбора FETCH".into(),
    });
    fetcher.state.lock().unwrap().outcome = partial;
    assert!(service.sync_mailbox(&account.id, mailbox.id).await.is_err());
    let repo = MessageRepo::new(env.pool.clone());
    assert!(repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 10)
        .await
        .unwrap()
        .is_some());
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap().0, 1);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .uid_validity,
        Some(1)
    );
    env.cleanup().await;
}

#[tokio::test]
async fn repeated_sync_updates_flags_of_existing_messages() {
    let env = TempEnv::new("sync-flags").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-flags").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![unread_message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let before = repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap();
    assert_eq!(before[0].flags, 0);

    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 11, vec![message(10)]);
    }
    // Сбросим курсор, чтобы сервер снова вернул письмо в выдаче.
    let repo_mail = MailboxRepo::new(env.pool.clone());
    repo_mail
        .set_uid_validity_only(mailbox.id, Some(1))
        .await
        .unwrap();
    repo_mail
        .update_sync_state(mailbox.id, Some(1), Some(11), None, None, None, None)
        .await
        .unwrap();
    let summary = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(summary.duplicates, 1);
    let after = repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].flags & 1, 1);

    env.cleanup().await;
}

#[tokio::test]
async fn sync_account_continues_after_folder_error() {
    let env = TempEnv::new("sync-account").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-many").await;
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let mut sent_new = common::sample_mailbox(&account.id, "Sent");
    sent_new.name = "Sent".into();
    sent_new.role = "sent".into();
    let sent = mailboxes.create(&sent_new).await.unwrap();

    let fetcher = fetcher_with(outcome(1, 11, vec![message(10)]));
    {
        let mut state = fetcher.state.lock().unwrap();
        state
            .fetch_errors
            .insert("INBOX".into(), "сервер недоступен".into());
    }
    let service = service(&env, &account, fetcher.clone());
    let progress = Arc::new(Mutex::new(Vec::new()));
    let progress_clone = progress.clone();
    let summary = service
        .sync_account(&account.id, |event| {
            progress_clone.lock().unwrap().push(event);
        })
        .await
        .unwrap();

    assert_eq!(summary.folders_total, 2);
    assert_eq!(summary.folders_failed, 1);
    assert_eq!(summary.folders_succeeded, 1);
    let failed = summary
        .results
        .iter()
        .find(|r| r.mailbox_id == inbox.id)
        .unwrap();
    assert!(!failed.ok);
    assert!(failed.error.is_some());
    let ok = summary
        .results
        .iter()
        .find(|r| r.mailbox_id == sent.id)
        .unwrap();
    assert!(ok.ok);
    assert_eq!(summary.stored, 1);
    assert_eq!(
        MessageRepo::new(env.pool.clone())
            .list_by_mailbox(sent.id, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    {
        let events = progress.lock().unwrap();
        assert_eq!(events.first().unwrap().state, "started");
        assert_eq!(events.last().unwrap().state, "done");
        assert_eq!(events.first().unwrap().total, 2);
    }

    env.cleanup().await;
}

#[tokio::test]
async fn mark_seen_stores_on_server_then_updates_locally() {
    let env = TempEnv::new("sync-seen").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-seen").await;
    let fetcher = fetcher_with(outcome(1, 2, Vec::new()));
    // Создаём письмо с UID 10 без флага \Seen вручную через синхронизацию.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 11, vec![unread_message(10)]);
    }
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let msg = repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap()[0].clone();
    assert_eq!(msg.flags & 1, 0);

    let changed = service.mark_seen(msg.id).await.unwrap();
    assert!(changed);
    let calls = fetcher.state.lock().unwrap().seen_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].uid, 10);
    assert_eq!(calls[0].mailbox_remote_key, "INBOX");
    let after = repo.get(msg.id).await.unwrap().unwrap();
    assert_eq!(after.flags & 1, 1);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 0);

    // Повторный вызов не отправляет STORE.
    let again = service.mark_seen(msg.id).await.unwrap();
    assert!(!again);
    assert_eq!(fetcher.state.lock().unwrap().seen_calls.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn mark_seen_server_error_keeps_local_flag_unread() {
    let env = TempEnv::new("sync-seen-err").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-seen-err").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![unread_message(10)]));
    {
        let mut state = fetcher.state.lock().unwrap();
        state
            .seen_errors
            .insert("INBOX".into(), "NO permission".into());
    }
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let msg = repo.list_by_mailbox(mailbox.id, 10, 0).await.unwrap()[0].clone();

    let result = service.mark_seen(msg.id).await;
    assert!(result.is_err());
    let after = repo.get(msg.id).await.unwrap().unwrap();
    assert_eq!(after.flags & 1, 0);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 1);
    assert_eq!(fetcher.state.lock().unwrap().seen_calls.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn failed_message_keeps_cursor_and_is_retried_without_duplicates() {
    let env = TempEnv::new("sync-fail").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-fail").await;
    let mut first = outcome(1, 21, vec![message(10), message(11)]);
    first.failures = vec![FetchFailure {
        uid: 11,
        reason: "слишком большой литерал".into(),
    }];
    let fetcher = fetcher_with(first);
    let service = service(&env, &account, fetcher.clone());

    let summary = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(summary.stored, 1);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.failures[0].uid, 11);
    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    // Курсор остановился перед проблемным UID 11, а не на UIDNEXT 21.
    assert_eq!(saved.last_uid, Some(10));
    assert_eq!(saved.uid_next, Some(21));

    // Сервер теперь отдаёт письмо 11 целиком; повторная синхронизация
    // запрашивает с last_uid=10 и не дублирует письмо 10.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 21, vec![message(10), message(11)]);
    }
    let retry = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(retry.stored, 1);
    assert_eq!(retry.failed, 0);
    let list = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(mailbox.id, 10, 0)
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(
        MailboxRepo::new(env.pool.clone())
            .get(mailbox.id)
            .await
            .unwrap()
            .unwrap()
            .last_uid,
        Some(11)
    );
    {
        let calls = fetcher.calls.lock().unwrap();
        assert_eq!(calls[0].last_uid, None);
        assert_eq!(calls[1].last_uid, Some(10));
    }

    env.cleanup().await;
}

#[tokio::test]
async fn malformed_without_uid_does_not_advance_cursor() {
    let env = TempEnv::new("sync-malformed").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-malformed").await;
    let mut fetched = outcome(1, 31, vec![message(10)]);
    fetched.failures = vec![FetchFailure {
        uid: 0,
        reason: "некорректный литерал".into(),
    }];
    let fetcher = fetcher_with(fetched);
    let service = service(&env, &account, fetcher);
    let summary = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(summary.failed, 1);
    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.last_uid, None);
    assert_eq!(saved.uid_validity, Some(1));

    env.cleanup().await;
}

use rustmail_core::db::SqlitePool;

/// Фактический счётчик непрочитанных из таблицы mailboxes.
async fn stored_unread(pool: &SqlitePool, mailbox_id: i64) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT unread_count FROM mailboxes WHERE id = ?1")
        .bind(mailbox_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn seed_two_unread(
    env: &TempEnv,
    fetcher: &Arc<FakeFetcher>,
    service: &SyncService,
    account: &rustmail_core::adapters::sqlite::AccountRecord,
    mailbox: &rustmail_core::adapters::sqlite::MailboxRecord,
) -> Vec<rustmail_core::adapters::sqlite::MessageRecord> {
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 12, vec![unread_message(10), unread_message(11)]);
    }
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    MessageRepo::new(env.pool.clone())
        .list_by_mailbox(mailbox.id, 10, 0)
        .await
        .unwrap()
}

#[tokio::test]
async fn bulk_mark_seen_updates_only_confirmed_messages() {
    let env = TempEnv::new("bulk-seen").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-bulk").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &mailbox).await;
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();

    let result = service.mark_messages_seen(mailbox.id, &ids).await.unwrap();
    assert_eq!(result.requested, 2);
    assert_eq!(result.processed, 2);
    assert_eq!(result.failed, 0);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 0);
    let calls = fetcher.state.lock().unwrap().seen_many_calls.clone();
    assert_eq!(calls.len(), 1);
    let mut uids = calls[0].uids.clone();
    uids.sort_unstable();
    assert_eq!(uids, vec![10, 11]);
    let repo = MessageRepo::new(env.pool.clone());
    for id in &ids {
        assert_eq!(repo.get(*id).await.unwrap().unwrap().flags & 1, 1);
    }

    // Повторный вызов не отправляет STORE для уже прочитанных.
    let again = service.mark_messages_seen(mailbox.id, &ids).await.unwrap();
    assert_eq!(again.processed, 0);
    assert_eq!(fetcher.state.lock().unwrap().seen_many_calls.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn bulk_mark_seen_server_error_keeps_flags_unread() {
    let env = TempEnv::new("bulk-seen-err").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-bulk-err").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &mailbox).await;
    {
        let mut state = fetcher.state.lock().unwrap();
        state
            .seen_many_errors
            .insert("INBOX".into(), "NO permission".into());
    }
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
    let result = service.mark_messages_seen(mailbox.id, &ids).await.unwrap();
    assert_eq!(result.processed, 0);
    assert_eq!(result.failed, 2);
    assert!(!result.errors.is_empty());
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 2);
    let repo = MessageRepo::new(env.pool.clone());
    for id in &ids {
        assert_eq!(repo.get(*id).await.unwrap().unwrap().flags & 1, 0);
    }

    env.cleanup().await;
}

#[tokio::test]
async fn bulk_mark_seen_partial_failure_stores_actual_unread_count() {
    let env = TempEnv::new("bulk-seen-partial").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-bulk-partial").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 111, (10..=110).map(unread_message).collect());
        // UID идут по убыванию: первая порция (110..=11) падает, вторая (10) проходит.
        state.seen_many_fail_uids.insert(11);
    }
    service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 101);

    let result = service.mark_mailbox_seen(mailbox.id).await.unwrap();
    assert_eq!(result.processed, 1);
    assert_eq!(result.failed, 100);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 100);

    env.cleanup().await;
}

#[tokio::test]
async fn mark_mailbox_seen_marks_all_unread() {
    let env = TempEnv::new("bulk-all-seen").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-all").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &mailbox).await;

    let result = service.mark_mailbox_seen(mailbox.id).await.unwrap();
    assert_eq!(result.processed, 2);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 0);
    let repo = MessageRepo::new(env.pool.clone());
    for message in &messages {
        assert_eq!(repo.get(message.id).await.unwrap().unwrap().flags & 1, 1);
    }

    env.cleanup().await;
}

#[tokio::test]
async fn move_messages_to_archive_removes_label_after_server_success() {
    let env = TempEnv::new("bulk-move").await;
    let (account, inbox, archive) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-move").await;
        {
            let mailboxes = MailboxRepo::new(env.pool.clone());
            let mut update = inbox.clone();
            update.role = "inbox".into();
            mailboxes.update(&update).await.unwrap();
        }
        let mut archive_input = common::sample_mailbox(&account.id, "Archive");
        archive_input.name = "Archive".into();
        archive_input.remote_key = "Archive".into();
        archive_input.role = "archive".into();
        let archive = MailboxRepo::new(env.pool.clone())
            .create(&archive_input)
            .await
            .unwrap();
        (account, inbox, archive)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();

    let result = service
        .move_messages(inbox.id, &ids, "archive")
        .await
        .unwrap();
    assert_eq!(result.processed, 2);
    assert_eq!(stored_unread(&env.pool, inbox.id).await, 0);
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].destination_remote_key, archive.remote_key);
    let repo = MessageRepo::new(env.pool.clone());
    assert!(repo
        .list_by_mailbox(inbox.id, 10, 0)
        .await
        .unwrap()
        .is_empty());
    // Метка архива и счётчики обновляются сразу, без ресинка.
    let archived = repo.list_by_mailbox(archive.id, 10, 0).await.unwrap();
    assert_eq!(archived.len(), 2);
    assert_eq!(stored_unread(&env.pool, archive.id).await, 2);
    let labels = repo.labels_for_message(ids[0]).await.unwrap();
    assert_eq!(labels, vec![archive.id]);
    let scope_counts: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT total_count, unread_count FROM mailboxes WHERE id IN (?1, ?2) ORDER BY id",
    )
    .bind(inbox.id)
    .bind(archive.id)
    .fetch_all(&env.pool)
    .await
    .unwrap();
    assert_eq!(scope_counts[0], (0, 0));
    assert_eq!(scope_counts[1], (2, 2));

    // Разархивация: те же письма возвращаются в «Входящие» на сервере.
    // MOVE выдаёт новый UID в папке назначения; сначала узнаём его через FETCH.
    service.sync_mailbox(&account.id, archive.id).await.unwrap();
    let result = service
        .move_messages(archive.id, &ids, "inbox")
        .await
        .unwrap();
    assert_eq!(result.processed, 2);
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].destination_remote_key, inbox.remote_key);
    assert_eq!(
        calls[1].uids,
        vec![
            messages[0].remote_uid.unwrap() as u32,
            messages[1].remote_uid.unwrap() as u32,
        ]
    );
    assert!(repo
        .list_by_mailbox(archive.id, 10, 0)
        .await
        .unwrap()
        .is_empty());
    let back = repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap();
    assert_eq!(back.len(), 2);
    assert_eq!(stored_unread(&env.pool, inbox.id).await, 2);
    let labels = repo.labels_for_message(ids[0]).await.unwrap();
    assert_eq!(labels, vec![inbox.id]);

    // Ресинк «Входящих» после разархивации: те же raw-письма с новыми UID
    // сервера — дубликатов нет, локальные письма получают новые UID.
    let remapped: Vec<rustmail_core::ports::imap::FetchedMessage> = (0..2u32)
        .map(|index| rustmail_core::ports::imap::FetchedMessage {
            uid: 41 + index,
            flags: vec!["seen".into()],
            raw: raw_message(10 + index),
        })
        .collect();
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcome = outcome(1, 50, remapped);
    }
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let after = repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap();
    assert_eq!(after.len(), 2);
    let mut new_uids: Vec<i64> = after.iter().map(|m| m.remote_uid.unwrap()).collect();
    new_uids.sort();
    assert_eq!(new_uids, vec![41, 42]);

    env.cleanup().await;
}

#[tokio::test]
async fn move_single_message_to_archive_moves_only_that_message() {
    let env = TempEnv::new("bulk-move-one").await;
    let (account, inbox, archive) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-move-one").await;
        let mut archive_input = common::sample_mailbox(&account.id, "Archive");
        archive_input.name = "Archive".into();
        archive_input.remote_key = "Archive".into();
        archive_input.role = "archive".into();
        let archive = MailboxRepo::new(env.pool.clone())
            .create(&archive_input)
            .await
            .unwrap();
        (account, inbox, archive)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    let single = messages[0].id;

    let result = service
        .move_messages(inbox.id, &[single], "archive")
        .await
        .unwrap();
    assert_eq!(result.requested, 1);
    assert_eq!(result.processed, 1);
    assert_eq!(result.failed, 0);
    let repo = MessageRepo::new(env.pool.clone());
    let remaining = repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].id, single);
    let archived = repo.list_by_mailbox(archive.id, 10, 0).await.unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].id, single);
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].destination_remote_key, archive.remote_key);
    assert_eq!(calls[0].uids, vec![messages[0].remote_uid.unwrap() as u32]);

    env.cleanup().await;
}

#[tokio::test]
async fn move_to_archive_without_archive_folder_fails_and_keeps_labels() {
    let env = TempEnv::new("archive-missing").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-noarchive").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
    let err = service
        .move_messages(inbox.id, &ids, "archive")
        .await
        .unwrap_err();
    assert!(matches!(err, rustmail_core::CoreError::NotFound(_)));
    assert!(fetcher.state.lock().unwrap().move_calls.is_empty());
    let repo = MessageRepo::new(env.pool.clone());
    assert_eq!(
        repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap().len(),
        2
    );
    env.cleanup().await;
}

#[tokio::test]
async fn move_resolves_legacy_custom_archive_name_without_special_use() {
    for (tag, name, remote_key) in [
        ("legacy-en", "Archive", "Archive"),
        ("legacy-ru", "Архив", "&BBAEQARFBDgEMg-"),
    ] {
        let env = TempEnv::new(tag).await;
        let (account, inbox, archive) = {
            let (account, inbox) = seed_account_mailbox(&env.pool, &format!("acc-{tag}")).await;
            let mut input = common::sample_mailbox(&account.id, remote_key);
            input.name = name.into();
            input.remote_key = remote_key.into();
            input.role = "custom".into();
            let archive = MailboxRepo::new(env.pool.clone())
                .create(&input)
                .await
                .unwrap();
            (account, inbox, archive)
        };
        let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
        let service = service(&env, &account, fetcher.clone());
        let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;

        service
            .move_messages(inbox.id, &[messages[0].id], "archive")
            .await
            .unwrap();
        service
            .move_mailbox_messages(inbox.id, "archive")
            .await
            .unwrap();

        let calls = fetcher.state.lock().unwrap().move_calls.clone();
        assert_eq!(calls.len(), 2, "{tag}");
        assert_eq!(calls[0].destination_remote_key, archive.remote_key, "{tag}");
        assert_eq!(calls[1].destination_remote_key, archive.remote_key, "{tag}");
        let repo = MessageRepo::new(env.pool.clone());
        let archived = repo.list_by_mailbox(archive.id, 10, 0).await.unwrap();
        assert_eq!(archived.len(), 2, "{tag}");
        env.cleanup().await;
    }
}

#[tokio::test]
async fn archive_never_falls_back_to_trash_spam_or_ambiguous_folders() {
    let env = TempEnv::new("archive-no-false").await;
    let (account, inbox) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-no-false").await;
        let repo = MailboxRepo::new(env.pool.clone());
        let mut trash = common::sample_mailbox(&account.id, "Trash");
        trash.name = "Trash".into();
        trash.remote_key = "Trash".into();
        trash.role = "custom".into();
        repo.create(&trash).await.unwrap();
        let mut spam = common::sample_mailbox(&account.id, "Junk");
        spam.name = "Junk".into();
        spam.remote_key = "Junk".into();
        spam.role = "custom".into();
        repo.create(&spam).await.unwrap();
        (account, inbox)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
    let err = service
        .move_messages(inbox.id, &ids, "archive")
        .await
        .unwrap_err();
    assert!(matches!(err, rustmail_core::CoreError::NotFound(_)));
    assert!(fetcher.state.lock().unwrap().move_calls.is_empty());
    let repo = MessageRepo::new(env.pool.clone());
    assert_eq!(
        repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap().len(),
        2
    );
    env.cleanup().await;
}

#[tokio::test]
async fn move_messages_server_error_keeps_message_in_folder() {
    let env = TempEnv::new("bulk-move-err").await;
    let (account, inbox) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-move-err").await;
        let mut archive_input = common::sample_mailbox(&account.id, "Archive");
        archive_input.name = "Archive".into();
        archive_input.remote_key = "Archive".into();
        archive_input.role = "archive".into();
        MailboxRepo::new(env.pool.clone())
            .create(&archive_input)
            .await
            .unwrap();
        (account, inbox)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    {
        let mut state = fetcher.state.lock().unwrap();
        state.move_errors.insert("INBOX".into(), "TRYCREATE".into());
    }
    let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
    let result = service
        .move_messages(inbox.id, &ids, "archive")
        .await
        .unwrap();
    assert_eq!(result.processed, 0);
    assert_eq!(result.failed, 2);
    assert_eq!(
        MessageRepo::new(env.pool.clone())
            .list_by_mailbox(inbox.id, 10, 0)
            .await
            .unwrap()
            .len(),
        2
    );

    env.cleanup().await;
}

#[tokio::test]
async fn move_messages_rejects_unknown_role_and_missing_target() {
    let env = TempEnv::new("bulk-move-invalid").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-move-bad").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher);
    assert!(service.move_messages(inbox.id, &[], "trash").await.is_err());
    assert!(service.move_messages(inbox.id, &[], "spam").await.is_err());

    env.cleanup().await;
}

#[tokio::test]
async fn mark_messages_seen_deduplicates_repeated_ids_and_uids() {
    let env = TempEnv::new("bulk-dedupe-seen").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-dedupe-seen").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &mailbox).await;
    let ids = vec![
        messages[0].id,
        messages[0].id,
        messages[1].id,
        messages[1].id,
    ];

    let result = service.mark_messages_seen(mailbox.id, &ids).await.unwrap();
    assert_eq!(result.requested, 2);
    assert_eq!(result.processed, 2);
    assert_eq!(result.failed, 0);
    assert_eq!(stored_unread(&env.pool, mailbox.id).await, 0);
    let calls = fetcher.state.lock().unwrap().seen_many_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].uids.len(), 2);

    env.cleanup().await;
}

#[tokio::test]
async fn mark_mailbox_seen_requested_equals_folder_size() {
    let env = TempEnv::new("bulk-folder-seen").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-folder-seen").await;
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &mailbox).await;

    let first = service
        .mark_messages_seen(mailbox.id, &[messages[0].id])
        .await
        .unwrap();
    assert_eq!(first.processed, 1);

    // Выбор всей папки: requested — все письма папки, processed — только изменившиеся.
    let result = service.mark_mailbox_seen(mailbox.id).await.unwrap();
    assert_eq!(result.requested, 2);
    assert_eq!(result.processed, 1);
    assert_eq!(result.failed, 0);
    let repo = MessageRepo::new(env.pool.clone());
    for message in &messages {
        assert_eq!(repo.get(message.id).await.unwrap().unwrap().flags & 1, 1);
    }

    env.cleanup().await;
}

#[tokio::test]
async fn move_mailbox_messages_moves_whole_folder_without_duplicate_uids() {
    let env = TempEnv::new("bulk-folder-move").await;
    let (account, inbox) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-folder-move").await;
        let mut archive_input = common::sample_mailbox(&account.id, "Archive");
        archive_input.name = "Archive".into();
        archive_input.remote_key = "Archive".into();
        archive_input.role = "archive".into();
        MailboxRepo::new(env.pool.clone())
            .create(&archive_input)
            .await
            .unwrap();
        (account, inbox)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;

    // Повторяющиеся id не должны приводить к повторному действию над UID.
    let duplicated = vec![
        messages[0].id,
        messages[0].id,
        messages[1].id,
        messages[1].id,
    ];
    let result = service
        .move_messages(inbox.id, &duplicated, "archive")
        .await
        .unwrap();
    assert_eq!(result.requested, 2);
    assert_eq!(result.processed, 2);
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].uids.len(), 2);

    env.cleanup().await;
}

#[tokio::test]
async fn move_mailbox_messages_moves_every_message_of_folder() {
    let env = TempEnv::new("bulk-folder-move-all").await;
    let (account, inbox) = {
        let (account, inbox) = seed_account_mailbox(&env.pool, "acc-folder-move-all").await;
        let mut archive_input = common::sample_mailbox(&account.id, "Archive");
        archive_input.name = "Archive".into();
        archive_input.remote_key = "Archive".into();
        archive_input.role = "archive".into();
        MailboxRepo::new(env.pool.clone())
            .create(&archive_input)
            .await
            .unwrap();
        (account, inbox)
    };
    let fetcher = fetcher_with(outcome(1, 1, Vec::new()));
    let service = service(&env, &account, fetcher.clone());
    let messages = seed_two_unread(&env, &fetcher, &service, &account, &inbox).await;
    assert_eq!(messages.len(), 2);

    let result = service
        .move_mailbox_messages(inbox.id, "archive")
        .await
        .unwrap();
    assert_eq!(result.requested, 2);
    assert_eq!(result.processed, 2);
    assert_eq!(result.failed, 0);
    let repo = MessageRepo::new(env.pool.clone());
    assert_eq!(repo.count_by_mailbox(inbox.id).await.unwrap().0, 0);

    env.cleanup().await;
}

#[tokio::test]
async fn sync_refreshes_flags_of_existing_messages() {
    let env = TempEnv::new("sync-flags").await;
    let (account, mailbox) = seed_account_mailbox(&env.pool, "acc-flags").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![message(10), unread_message(11)]));
    let service = service(&env, &account, fetcher.clone());

    let first = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(first.stored, 2);
    assert_eq!(first.unread_count, 1);
    assert_eq!(first.flags_updated, 0);

    // В другом клиенте письмо 11 прочитано, а письмо 10 снова стало непрочитанным.
    fetcher.state.lock().unwrap().remote_flags = vec![
        RemoteFlags {
            uid: 10,
            flags: Vec::new(),
        },
        RemoteFlags {
            uid: 11,
            flags: vec!["seen".into()],
        },
    ];

    let second = service.sync_mailbox(&account.id, mailbox.id).await.unwrap();
    assert_eq!(second.stored, 0);
    assert_eq!(second.flags_updated, 2);
    assert_eq!(second.total_count, 2);
    assert_eq!(second.unread_count, 1);

    let repo = MessageRepo::new(env.pool.clone());
    let row10 = repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 10)
        .await
        .unwrap()
        .unwrap();
    let row11 = repo
        .find_by_remote_uid(&account.id, mailbox.id, 1, 11)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row10.flags & 1, 0);
    assert_eq!(row11.flags & 1, 1);
    assert_eq!(repo.count_by_mailbox(mailbox.id).await.unwrap(), (2, 1));

    let saved = MailboxRepo::new(env.pool.clone())
        .get(mailbox.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.unread_count, 1);

    env.cleanup().await;
}

async fn set_role(
    env: &TempEnv,
    mailbox: &rustmail_core::adapters::sqlite::MailboxRecord,
    role: &str,
) {
    let mut updated = mailbox.clone();
    updated.role = role.into();
    MailboxRepo::new(env.pool.clone())
        .update(&updated)
        .await
        .unwrap();
}

async fn add_folder(
    env: &TempEnv,
    account: &rustmail_core::adapters::sqlite::AccountRecord,
    key: &str,
    role: &str,
) -> rustmail_core::adapters::sqlite::MailboxRecord {
    let mut input = common::sample_mailbox(&account.id, key);
    input.name = key.into();
    input.remote_key = key.into();
    input.role = role.into();
    MailboxRepo::new(env.pool.clone())
        .create(&input)
        .await
        .unwrap()
}

#[tokio::test]
async fn restore_from_trash_returns_messages_to_original_folder() {
    let env = TempEnv::new("trash-restore").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-restore").await;
    set_role(&env, &inbox, "inbox").await;
    let work = add_folder(&env, &account, "Work", "custom").await;
    let mut trash = add_folder(&env, &account, "Trash", "trash").await;
    trash.uid_validity = Some(2);
    MailboxRepo::new(env.pool.clone())
        .update(&trash)
        .await
        .unwrap();
    let fetcher = fetcher_with(outcome(2, 12, vec![unread_message(10), unread_message(11)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, work.id).await.unwrap();
    let work_messages = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(work.id, 10, 0)
        .await
        .unwrap();
    assert_eq!(work_messages.len(), 2);
    let ids: Vec<i64> = work_messages.iter().map(|m| m.id).collect();

    let moved = service.move_messages(work.id, &ids, "trash").await.unwrap();
    assert_eq!(moved.processed, 2);
    // Письма сразу видны в корзине, без повторной синхронизации.
    assert_eq!(
        MessageRepo::new(env.pool.clone())
            .list_by_mailbox(trash.id, 10, 0)
            .await
            .unwrap()
            .len(),
        2
    );

    service.sync_mailbox(&account.id, trash.id).await.unwrap();
    let result = service.restore_from_trash(trash.id, &ids).await.unwrap();
    assert_eq!(result.processed, 2);
    assert_eq!(result.failed, 0);
    assert!(!result.fell_back_to_inbox);
    assert_eq!(result.restored.len(), 2);
    assert!(result.restored.iter().all(|r| r.mailbox_id == work.id));
    assert!(result.restored.iter().all(|r| !r.fell_back_to_inbox));
    let repo = MessageRepo::new(env.pool.clone());
    for id in &ids {
        let labels = repo.mailbox_ids_for_message(*id).await.unwrap();
        assert!(labels.contains(&work.id));
        assert!(!labels.contains(&trash.id));
    }
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    let restore_call = calls.last().unwrap();
    assert_eq!(restore_call.mailbox_remote_key, "Trash");
    assert_eq!(restore_call.destination_remote_key, "Work");

    env.cleanup().await;
}

#[tokio::test]
async fn restore_from_trash_falls_back_to_inbox_when_origin_unknown() {
    let env = TempEnv::new("trash-fallback").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-fallback").await;
    set_role(&env, &inbox, "inbox").await;
    let trash = add_folder(&env, &account, "Trash", "trash").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![unread_message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let msgs = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(inbox.id, 10, 0)
        .await
        .unwrap();
    let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
    service
        .move_messages(inbox.id, &ids, "trash")
        .await
        .unwrap();
    let sha = MessageRepo::new(env.pool.clone())
        .get(ids[0])
        .await
        .unwrap()
        .unwrap()
        .blob_sha256
        .unwrap();
    MessageRepo::new(env.pool.clone())
        .clear_trash_origin(&account.id, &sha)
        .await
        .unwrap();

    service.sync_mailbox(&account.id, trash.id).await.unwrap();
    let result = service.restore_from_trash(trash.id, &ids).await.unwrap();
    assert_eq!(result.processed, 1);
    assert!(result.fell_back_to_inbox);
    assert_eq!(result.restored.len(), 1);
    assert_eq!(result.restored[0].mailbox_id, inbox.id);
    assert!(result.restored[0].fell_back_to_inbox);

    env.cleanup().await;
}

#[tokio::test]
async fn delete_forever_expunges_on_server_and_removes_locally() {
    let env = TempEnv::new("trash-delete").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-delete").await;
    set_role(&env, &inbox, "inbox").await;
    let trash = add_folder(&env, &account, "Trash", "trash").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![unread_message(10), unread_message(11)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let msgs = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(inbox.id, 10, 0)
        .await
        .unwrap();
    let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
    service
        .move_messages(inbox.id, &ids, "trash")
        .await
        .unwrap();

    service.sync_mailbox(&account.id, trash.id).await.unwrap();
    let result = service.delete_forever(trash.id, &ids).await.unwrap();
    assert_eq!(result.processed, 2);
    assert_eq!(result.failed, 0);
    let calls = fetcher.state.lock().unwrap().delete_calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mailbox_remote_key, "Trash");
    let mut uids = calls[0].uids.clone();
    uids.sort_unstable();
    assert_eq!(uids, vec![10, 11]);
    let repo = MessageRepo::new(env.pool.clone());
    for id in &ids {
        assert!(repo.get(*id).await.unwrap().is_none());
    }

    env.cleanup().await;
}

#[tokio::test]
async fn delete_forever_server_error_keeps_messages() {
    let env = TempEnv::new("trash-delete-err").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-delete-err").await;
    set_role(&env, &inbox, "inbox").await;
    let trash = add_folder(&env, &account, "Trash", "trash").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![unread_message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let msgs = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(inbox.id, 10, 0)
        .await
        .unwrap();
    let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
    service
        .move_messages(inbox.id, &ids, "trash")
        .await
        .unwrap();
    service.sync_mailbox(&account.id, trash.id).await.unwrap();
    {
        let mut state = fetcher.state.lock().unwrap();
        state
            .delete_errors
            .insert("Trash".into(), "NO permission".into());
    }
    let result = service.delete_forever(trash.id, &ids).await.unwrap();
    assert_eq!(result.processed, 0);
    assert_eq!(result.failed, 1);
    assert!(MessageRepo::new(env.pool.clone())
        .get(ids[0])
        .await
        .unwrap()
        .is_some());

    env.cleanup().await;
}

#[tokio::test]
async fn unarchive_without_inbox_fails_and_keeps_messages_in_archive() {
    let env = TempEnv::new("unarchive-no-inbox").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-no-inbox").await;
    // Роль «inbox» намеренно не проставлена: папки «Входящие» на сервере нет.
    let archive = add_folder(&env, &account, "Archive", "archive").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![unread_message(10)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let msgs = MessageRepo::new(env.pool.clone())
        .list_by_mailbox(inbox.id, 10, 0)
        .await
        .unwrap();
    let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
    service
        .move_messages(inbox.id, &ids, "archive")
        .await
        .unwrap();
    let before = fetcher.state.lock().unwrap().move_calls.len();

    let err = service
        .move_messages(archive.id, &ids, "inbox")
        .await
        .unwrap_err();
    assert!(matches!(err, rustmail_core::error::CoreError::NotFound(_)));
    assert!(err.to_string().contains("Входящие"));
    let repo = MessageRepo::new(env.pool.clone());
    assert_eq!(
        repo.list_by_mailbox(archive.id, 10, 0).await.unwrap().len(),
        1
    );
    assert_eq!(
        repo.labels_for_message(ids[0]).await.unwrap(),
        vec![archive.id]
    );
    assert_eq!(fetcher.state.lock().unwrap().move_calls.len(), before);

    env.cleanup().await;
}

#[tokio::test]
async fn unarchive_and_trash_restore_use_different_destinations() {
    let env = TempEnv::new("unarchive-vs-restore").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-unarchive-restore").await;
    set_role(&env, &inbox, "inbox").await;
    let archive = add_folder(&env, &account, "Archive", "archive").await;
    let trash = add_folder(&env, &account, "Trash", "trash").await;
    let fetcher = fetcher_with(outcome(1, 12, vec![unread_message(10), unread_message(11)]));
    let service = service(&env, &account, fetcher.clone());
    service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let msgs = repo.list_by_mailbox(inbox.id, 10, 0).await.unwrap();
    let first = msgs[0].id;
    let second = msgs[1].id;

    // Письмо 1: корзина → восстановление возвращает в исходную папку (Inbox).
    service
        .move_messages(inbox.id, &[first], "trash")
        .await
        .unwrap();
    service.sync_mailbox(&account.id, trash.id).await.unwrap();
    let restored = service
        .restore_from_trash(trash.id, &[first])
        .await
        .unwrap();
    assert_eq!(restored.processed, 1);
    assert_eq!(restored.restored[0].mailbox_id, inbox.id);

    // Письмо 2: архив → разархивация возвращает в Inbox (отдельная операция).
    service
        .move_messages(inbox.id, &[second], "archive")
        .await
        .unwrap();
    fetcher.state.lock().unwrap().outcomes.insert(
        "Archive".into(),
        outcome(
            1,
            12,
            vec![unread_message(msgs[1].remote_uid.unwrap() as u32)],
        ),
    );
    service.sync_mailbox(&account.id, archive.id).await.unwrap();
    let unarchived = service
        .move_messages(archive.id, &[second], "inbox")
        .await
        .unwrap();
    assert_eq!(unarchived.processed, 1);
    assert_eq!(
        repo.labels_for_message(second).await.unwrap(),
        vec![inbox.id]
    );
    assert_eq!(
        repo.labels_for_message(first).await.unwrap(),
        vec![inbox.id]
    );
    let calls = fetcher.state.lock().unwrap().move_calls.clone();
    let unarchive_call = calls.last().unwrap();
    assert_eq!(unarchive_call.mailbox_remote_key, "Archive");
    assert_eq!(unarchive_call.destination_remote_key, "INBOX");

    env.cleanup().await;
}

#[tokio::test]
async fn sync_account_discovers_spam_and_updates_folders_and_counts() {
    let env = TempEnv::new("sync-account-spam").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-spam").await;
    let fetcher = fetcher_with(outcome(1, 2, Vec::new()));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![
            remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox),
            remote_mailbox("Sent", "Отправленные", MailboxRole::Sent),
            remote_mailbox("Spam", "Спам", MailboxRole::Spam),
        ];
        state
            .outcomes
            .insert("Sent".into(), outcome(1, 8, vec![message(7)]));
        state
            .outcomes
            .insert("Spam".into(), outcome(1, 4, vec![unread_message(3)]));
    }
    let service = service(&env, &account, fetcher.clone());

    let summary = service.sync_account(&account.id, |_| {}).await.unwrap();
    assert_eq!(summary.folders_total, 3);
    assert_eq!(summary.folders_succeeded, 3);
    assert_eq!(summary.folders_failed, 0);
    assert_eq!(fetcher.state.lock().unwrap().probe_calls, 1);

    let mailboxes = MailboxRepo::new(env.pool.clone());
    let all = mailboxes.list_by_account(&account.id).await.unwrap();
    assert_eq!(all.len(), 3);

    let spam = all.iter().find(|m| m.remote_key == "Spam").unwrap();
    assert_eq!(spam.name, "Спам");
    assert_eq!(spam.role, "spam");
    assert_eq!(spam.total_count, 1);
    assert_eq!(spam.unread_count, 1);
    assert_eq!(spam.last_uid, Some(3));

    let sent = all.iter().find(|m| m.remote_key == "Sent").unwrap();
    assert_eq!(sent.total_count, 1);
    assert_eq!(sent.unread_count, 0);
    assert_eq!(sent.last_uid, Some(7));

    let inbox_after = mailboxes.get(inbox.id).await.unwrap().unwrap();
    assert_eq!(inbox_after.total_count, 0);

    // Новое письмо в «Спаме» видно в локальном списке без отдельного открытия папки.
    let repo = MessageRepo::new(env.pool.clone());
    let spam_list = repo.list_by_mailbox(spam.id, 10, 0).await.unwrap();
    assert_eq!(spam_list.len(), 1);
    assert_eq!(spam_list[0].remote_uid, Some(3));
    assert_eq!(stored_unread(&env.pool, spam.id).await, 1);

    env.cleanup().await;
}

#[tokio::test]
async fn idle_sync_notifies_and_sidebar_gets_new_inbox_unread_count() {
    use rustmail_core::services::idle_watcher::{ExecutorSyncTrigger, IdleSyncTrigger};
    use rustmail_core::services::sync_coordinator::SyncCoordinator;

    let env = TempEnv::new("idle-unread").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-idle-unread").await;
    let fetcher = fetcher_with(outcome(1, 2, Vec::new()));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox)];
        state
            .outcomes
            .insert("INBOX".into(), outcome(1, 11, vec![unread_message(10)]));
    }
    let service = Arc::new(service(&env, &account, fetcher.clone()));
    let notified = Arc::new(Mutex::new(Vec::<(String, usize, usize)>::new()));
    let captured = notified.clone();
    let trigger = ExecutorSyncTrigger {
        executor: service,
        coordinator: Arc::new(SyncCoordinator::new()),
        busy_wait: std::time::Duration::from_millis(5),
        max_wait: std::time::Duration::from_millis(500),
        notifier: Some(Arc::new(move |summary| {
            captured.lock().unwrap().push((
                summary.account_id.clone(),
                summary.stored,
                summary.fetched,
            ));
        })),
    };

    trigger.run_sync(&account.id).await;

    let events = notified.lock().unwrap().clone();
    assert_eq!(events.len(), 1, "IDLE-синхронизация должна уведомить UI");
    assert_eq!(events[0].0, account.id);
    assert_eq!(events[0].1, 1, "сохранено одно новое письмо");

    let mailboxes = MailboxRepo::new(env.pool.clone());
    let inbox_after = mailboxes.get(inbox.id).await.unwrap().unwrap();
    assert_eq!(inbox_after.unread_count, 1);
    assert_eq!(stored_unread(&env.pool, inbox.id).await, 1);
    env.cleanup().await;
}

#[tokio::test]
async fn folder_sync_is_not_account_sync() {
    let env = TempEnv::new("sync-folder-not-account").await;
    let (account, inbox) = seed_account_mailbox(&env.pool, "acc-partial").await;
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let mut spam_new = common::sample_mailbox(&account.id, "Spam");
    spam_new.name = "Спам".into();
    spam_new.role = "spam".into();
    let spam = mailboxes.create(&spam_new).await.unwrap();

    let fetcher = fetcher_with(outcome(1, 2, Vec::new()));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![
            remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox),
            remote_mailbox("Spam", "Спам", MailboxRole::Spam),
        ];
        state
            .outcomes
            .insert("INBOX".into(), outcome(1, 11, vec![message(10)]));
        state
            .outcomes
            .insert("Spam".into(), outcome(1, 6, vec![unread_message(5)]));
    }
    let service = service(&env, &account, fetcher.clone());

    let summary = service.sync_mailbox(&account.id, inbox.id).await.unwrap();
    assert_eq!(summary.stored, 1);
    assert_eq!(summary.failed, 0);

    let spam_after = mailboxes.get(spam.id).await.unwrap().unwrap();
    assert_eq!(spam_after.total_count, 0);
    assert_eq!(spam_after.unread_count, 0);
    assert_eq!(spam_after.last_uid, None);
    assert_eq!(fetcher.state.lock().unwrap().probe_calls, 0);

    // Только полная синхронизация аккаунта доходит до «Спама» и обновляет его.
    let account_summary = service.sync_account(&account.id, |_| {}).await.unwrap();
    assert_eq!(account_summary.folders_total, 2);
    let spam_after = mailboxes.get(spam.id).await.unwrap().unwrap();
    assert_eq!(spam_after.total_count, 1);
    assert_eq!(spam_after.unread_count, 1);
    assert_eq!(spam_after.last_uid, Some(5));

    env.cleanup().await;
}

#[tokio::test]
async fn repeated_account_sync_does_not_duplicate_and_updates_unread_counts() {
    let env = TempEnv::new("sync-account-dedup").await;
    let (account, _inbox) = seed_account_mailbox(&env.pool, "acc-dedup").await;
    let fetcher = fetcher_with(outcome(1, 2, Vec::new()));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![
            remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox),
            remote_mailbox("Sent", "Отправленные", MailboxRole::Sent),
            remote_mailbox("Spam", "Спам", MailboxRole::Spam),
        ];
        state
            .outcomes
            .insert("Sent".into(), outcome(1, 8, vec![message(7)]));
        state
            .outcomes
            .insert("Spam".into(), outcome(1, 4, vec![unread_message(3)]));
    }
    let service = service(&env, &account, fetcher.clone());
    service.sync_account(&account.id, |_| {}).await.unwrap();

    let mailboxes = MailboxRepo::new(env.pool.clone());
    let all = mailboxes.list_by_account(&account.id).await.unwrap();
    let spam = all.iter().find(|m| m.remote_key == "Spam").unwrap();
    let sent = all.iter().find(|m| m.remote_key == "Sent").unwrap();

    // Повторный FETCH тех же UID (потеря курсора) не создаёт дубликатов.
    mailboxes
        .update_sync_state(sent.id, Some(1), Some(8), None, None, None, None)
        .await
        .unwrap();
    mailboxes
        .update_sync_state(spam.id, Some(1), Some(4), None, None, None, None)
        .await
        .unwrap();
    let second = service.sync_account(&account.id, |_| {}).await.unwrap();
    assert_eq!(second.stored, 0);
    let duplicates: usize = second
        .results
        .iter()
        .filter_map(|result| result.summary.as_ref())
        .map(|summary| summary.duplicates)
        .sum();
    assert_eq!(duplicates, 2);
    let repo = MessageRepo::new(env.pool.clone());
    assert_eq!(repo.list_by_mailbox(spam.id, 10, 0).await.unwrap().len(), 1);
    assert_eq!(repo.list_by_mailbox(sent.id, 10, 0).await.unwrap().len(), 1);
    assert_eq!(spam.unread_count, 1);

    // Сервер пометил письмо в «Спаме» прочитанным — счётчик обновляется после синхронизации.
    fetcher.state.lock().unwrap().remote_flags = vec![RemoteFlags {
        uid: 3,
        flags: vec!["\\Seen".into()],
    }];
    service.sync_account(&account.id, |_| {}).await.unwrap();
    let spam_after = mailboxes.get(spam.id).await.unwrap().unwrap();
    assert_eq!(spam_after.total_count, 1);
    assert_eq!(spam_after.unread_count, 0);
    assert_eq!(spam_after.last_uid, Some(3));

    env.cleanup().await;
}

/// Проверки менеджера фоновой синхронизации (Этап 8.1).
mod background_sync {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use rustmail_core::error::{CoreError, CoreResult};
    use rustmail_core::services::background_sync::{
        BackgroundSyncConfig, BackgroundSyncExecutor, BackgroundSyncManager, SyncAccount,
        SyncAccountDirectory,
    };
    use rustmail_core::services::sync::{AccountSyncSummary, FolderSyncResult, SyncSummary};
    use rustmail_core::services::sync_coordinator::{SyncCoordinator, SyncSource};
    use tokio::sync::{mpsc, Semaphore};

    struct FakeDirectory {
        accounts: Mutex<Vec<SyncAccount>>,
    }

    impl FakeDirectory {
        fn new(accounts: Vec<SyncAccount>) -> Self {
            Self {
                accounts: Mutex::new(accounts),
            }
        }

        fn set(&self, accounts: Vec<SyncAccount>) {
            *self.accounts.lock().unwrap() = accounts;
        }
    }

    #[async_trait]
    impl SyncAccountDirectory for FakeDirectory {
        async fn syncable_accounts(&self) -> CoreResult<Vec<SyncAccount>> {
            Ok(self.accounts.lock().unwrap().clone())
        }
    }

    #[derive(Clone)]
    enum Plan {
        Ok(usize),
        FailRetryable,
        FailAuth,
        Block,
    }

    struct FakeExecutor {
        plan: Mutex<VecDeque<Plan>>,
        default: Plan,
        calls: AtomicUsize,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        called_ids: Mutex<Vec<String>>,
        release: Arc<Semaphore>,
    }

    impl FakeExecutor {
        fn new(default: Plan) -> Self {
            Self {
                plan: Mutex::new(VecDeque::new()),
                default,
                calls: AtomicUsize::new(0),
                in_flight: AtomicUsize::new(0),
                max_in_flight: AtomicUsize::new(0),
                called_ids: Mutex::new(Vec::new()),
                release: Arc::new(Semaphore::new(0)),
            }
        }

        fn with_plan(plan: Vec<Plan>, default: Plan) -> Self {
            let executor = Self::new(default);
            *executor.plan.lock().unwrap() = plan.into();
            executor
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn max_in_flight(&self) -> usize {
            self.max_in_flight.load(Ordering::SeqCst)
        }

        fn called_ids(&self) -> Vec<String> {
            self.called_ids.lock().unwrap().clone()
        }

        fn next_plan(&self) -> Plan {
            self.plan
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| self.default.clone())
        }
    }

    fn summary(
        account_id: &str,
        folders_total: usize,
        folders_failed: usize,
        stored: usize,
    ) -> AccountSyncSummary {
        let folders_succeeded = folders_total - folders_failed;
        let results = (0..folders_succeeded)
            .map(|index| FolderSyncResult {
                mailbox_id: index as i64 + 1,
                mailbox_name: "INBOX".into(),
                ok: true,
                error: None,
                summary: Some(SyncSummary {
                    mailbox_id: index as i64 + 1,
                    fetched: stored,
                    stored,
                    duplicates: 0,
                    deleted: 0,
                    skipped_malformed: 0,
                    failed: 0,
                    failures: Vec::new(),
                    new_inbox_keys: Vec::new(),
                    uid_validity: 1,
                    uid_next: stored as u32 + 1,
                    flags_updated: 0,
                    total_count: stored as i64,
                    unread_count: stored as i64,
                }),
            })
            .collect();
        AccountSyncSummary {
            account_id: account_id.to_string(),
            folders_total,
            folders_succeeded,
            folders_failed,
            fetched: stored,
            stored,
            failed_messages: 0,
            results,
        }
    }

    #[async_trait]
    impl BackgroundSyncExecutor for FakeExecutor {
        async fn run_account_sync(&self, account_id: &str) -> CoreResult<AccountSyncSummary> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.called_ids.lock().unwrap().push(account_id.to_string());
            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(current, Ordering::SeqCst);
            let plan = self.next_plan();
            let result = match plan {
                Plan::Ok(stored) => Ok(summary(account_id, 1, 0, stored)),
                Plan::FailRetryable => Err(CoreError::Connection("нет сети".into())),
                Plan::FailAuth => Err(CoreError::Authentication("неверный пароль".into())),
                Plan::Block => {
                    let _ = self.release.acquire().await;
                    Ok(summary(account_id, 1, 0, 0))
                }
            };
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            result
        }
    }

    fn fast_config() -> BackgroundSyncConfig {
        BackgroundSyncConfig {
            tick: Duration::from_millis(5),
            initial_delay: Duration::from_millis(0),
            account_timeout: Duration::from_secs(2),
            retry_base: Duration::from_millis(40),
            retry_max: Duration::from_millis(120),
            resume_stagger: Duration::from_millis(0),
            wake_gap: Duration::from_secs(120),
            min_interval: Duration::from_millis(10),
            max_interval: Duration::from_secs(5),
        }
    }

    fn spawn_manager(manager: &Arc<BackgroundSyncManager>) {
        assert!(manager.try_start());
        tokio::spawn(Arc::clone(manager).run());
    }

    async fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration) {
        let started = Instant::now();
        while !condition() {
            if started.elapsed() > timeout {
                panic!("условие не выполнилось за {timeout:?}");
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn stop(manager: &Arc<BackgroundSyncManager>) {
        manager.request_shutdown();
        tokio::time::timeout(Duration::from_secs(2), manager.wait_finished())
            .await
            .expect("менеджер не остановился");
    }

    #[tokio::test]
    async fn manager_does_not_start_twice() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_secs(1)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::Ok(0)));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor,
            coordinator,
            fast_config(),
            None,
        ));
        assert!(manager.try_start());
        assert!(!manager.try_start());
        assert!(!manager.try_start());
        tokio::spawn(Arc::clone(&manager).run());
        stop(&manager).await;
        assert!(manager.is_finished());
    }

    #[tokio::test]
    async fn manual_sync_blocks_background_and_background_blocks_manual() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_millis(10)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::Block));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator.clone(),
            fast_config(),
            None,
        ));

        // Ручная операция держит блокировку — фон не должен запускаться.
        let manual = coordinator
            .try_acquire(SyncSource::Manual)
            .expect("ручная блокировка свободна");
        spawn_manager(&manager);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(executor.calls(), 0, "фон запущен при ручной синхронизации");

        // Ручная операция завершилась — фон подхватывает аккаунт.
        drop(manual);
        wait_until(|| executor.calls() >= 1, Duration::from_secs(1)).await;

        // Пока фон синхронизирует, ручная команда получает отказ, а не запускает вторую операцию.
        assert_eq!(coordinator.busy_source(), Some(SyncSource::Background));
        assert!(coordinator.try_acquire(SyncSource::Manual).is_none());
        assert_eq!(
            executor.max_in_flight(),
            1,
            "фон запустил параллельную синхронизацию"
        );

        // Остановка во время активной синхронизации отменяет её и освобождает блокировку.
        stop(&manager).await;
        assert!(
            !coordinator.is_busy(),
            "блокировка не освобождена после остановки"
        );
    }

    #[tokio::test]
    async fn manager_stops_cleanly_when_idle() {
        let directory = Arc::new(FakeDirectory::new(Vec::new()));
        let executor = Arc::new(FakeExecutor::new(Plan::Ok(0)));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor,
            coordinator,
            fast_config(),
            None,
        ));
        spawn_manager(&manager);
        tokio::time::sleep(Duration::from_millis(15)).await;
        stop(&manager).await;
        assert!(manager.is_finished());
    }

    #[tokio::test]
    async fn temporary_errors_back_off_without_spinning() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_millis(20)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::FailRetryable));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator.clone(),
            fast_config(),
            None,
        ));
        spawn_manager(&manager);
        tokio::time::sleep(Duration::from_millis(140)).await;
        stop(&manager).await;
        let calls = executor.calls();
        assert!(calls >= 1, "не было ни одной попытки");
        assert!(
            calls <= 4,
            "повторы не ограничены по частоте: {calls} попыток за 140 мс"
        );
        assert!(!coordinator.is_busy());
    }

    #[tokio::test]
    async fn authentication_error_uses_max_backoff() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_millis(10)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::FailAuth));
        let coordinator = Arc::new(SyncCoordinator::new());
        let mut config = fast_config();
        config.retry_base = Duration::from_millis(20);
        config.retry_max = Duration::from_millis(200);
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator,
            config,
            None,
        ));
        spawn_manager(&manager);
        tokio::time::sleep(Duration::from_millis(90)).await;
        stop(&manager).await;
        assert_eq!(
            executor.calls(),
            1,
            "постоянная ошибка повторялась слишком часто"
        );
    }

    #[tokio::test]
    async fn account_timeout_is_treated_as_temporary_error() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_millis(10)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::Block));
        let coordinator = Arc::new(SyncCoordinator::new());
        let mut config = fast_config();
        config.account_timeout = Duration::from_millis(25);
        config.retry_base = Duration::from_millis(200);
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator.clone(),
            config,
            None,
        ));
        spawn_manager(&manager);
        wait_until(|| executor.calls() >= 1, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        stop(&manager).await;
        assert_eq!(
            executor.calls(),
            1,
            "после таймаута не должно быть мгновенного повтора"
        );
        assert!(!coordinator.is_busy(), "таймаут не освободил блокировку");
    }

    #[tokio::test]
    async fn removed_accounts_stop_syncing_and_new_accounts_are_picked_up() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_secs(3)),
        )]));
        let executor = Arc::new(FakeExecutor::new(Plan::Ok(0)));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory.clone(),
            executor.clone(),
            coordinator,
            fast_config(),
            None,
        ));
        spawn_manager(&manager);
        wait_until(|| executor.calls() >= 1, Duration::from_secs(1)).await;

        // Аккаунт удалён/отключён: его интервал 3 с, поэтому новых вызовов быть не должно.
        directory.set(Vec::new());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            executor.calls(),
            1,
            "удалённый аккаунт продолжил синхронизироваться"
        );

        // Добавлен новый аккаунт — менеджер подхватывает его без перезапуска.
        directory.set(vec![SyncAccount::new("b", Some(Duration::from_millis(10)))]);
        wait_until(|| executor.calls() >= 2, Duration::from_secs(1)).await;
        assert_eq!(executor.called_ids().last().map(String::as_str), Some("b"));
        stop(&manager).await;
    }

    #[tokio::test]
    async fn notifier_fires_only_when_data_changed() {
        let directory = Arc::new(FakeDirectory::new(vec![SyncAccount::new(
            "a",
            Some(Duration::from_millis(10)),
        )]));
        let executor = Arc::new(FakeExecutor::with_plan(
            vec![Plan::Ok(0), Plan::Ok(0), Plan::Ok(2)],
            Plan::Ok(0),
        ));
        let coordinator = Arc::new(SyncCoordinator::new());
        let (tx, mut rx) = mpsc::unbounded_channel::<AccountSyncSummary>();
        let notifier = Arc::new(move |summary: &AccountSyncSummary| {
            let _ = tx.send(summary.clone());
        });
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator,
            fast_config(),
            Some(notifier),
        ));
        spawn_manager(&manager);
        wait_until(|| executor.calls() >= 2, Duration::from_secs(1)).await;
        assert!(
            rx.try_recv().is_err(),
            "уведомление отправлено без изменений данных"
        );
        wait_until(|| executor.calls() >= 3, Duration::from_secs(1)).await;
        let received = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("нет уведомления после изменений")
            .expect("канал закрыт");
        assert_eq!(received.stored, 2);
        stop(&manager).await;
    }

    #[tokio::test]
    async fn parallel_syncs_never_overlap_across_accounts() {
        let directory = Arc::new(FakeDirectory::new(vec![
            SyncAccount::new("a", Some(Duration::from_millis(10))),
            SyncAccount::new("b", Some(Duration::from_millis(10))),
        ]));
        let executor = Arc::new(FakeExecutor::new(Plan::Ok(1)));
        let coordinator = Arc::new(SyncCoordinator::new());
        let manager = Arc::new(BackgroundSyncManager::new(
            directory,
            executor.clone(),
            coordinator,
            fast_config(),
            None,
        ));
        spawn_manager(&manager);
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop(&manager).await;
        assert!(executor.calls() >= 2);
        assert_eq!(
            executor.max_in_flight(),
            1,
            "аккаунты синхронизировались параллельно"
        );
    }
}

mod idle_watcher_tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;

    use rustmail_core::domain::account::ImapSecurity;
    use rustmail_core::error::{CoreError, CoreResult};
    use rustmail_core::ports::imap::{
        IdleCycleOutcome, IdleWatchRequest, ImapCredentials, ImapEndpoint, ImapIdle,
    };
    use rustmail_core::services::background_sync::{
        BackgroundSyncConfig, BackgroundSyncExecutor, BackgroundSyncManager, SyncAccount,
        SyncAccountDirectory,
    };
    use rustmail_core::services::idle_watcher::{
        ExecutorSyncTrigger, IdleAccountSource, IdleSyncTrigger, IdleTarget, IdleWatcher,
        IdleWatcherConfig,
    };
    use rustmail_core::services::sync::AccountSyncSummary;
    use rustmail_core::services::sync_coordinator::{SyncCoordinator, SyncSource};

    type HandlerFn = dyn Fn(
            IdleWatchRequest,
            usize,
        ) -> Pin<Box<dyn Future<Output = CoreResult<IdleCycleOutcome>> + Send>>
        + Send
        + Sync;

    struct FakeIdle {
        calls: AtomicUsize,
        times: Mutex<Vec<Instant>>,
        handler: Box<HandlerFn>,
    }

    impl FakeIdle {
        fn new<F, Fut>(handler: F) -> Arc<Self>
        where
            F: Fn(IdleWatchRequest, usize) -> Fut + Send + Sync + 'static,
            Fut: Future<Output = CoreResult<IdleCycleOutcome>> + Send + 'static,
        {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                times: Mutex::new(Vec::new()),
                handler: Box::new(move |req, n| Box::pin(handler(req, n))),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ImapIdle for FakeIdle {
        async fn idle_cycle(&self, request: IdleWatchRequest) -> CoreResult<IdleCycleOutcome> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            self.times.lock().unwrap().push(Instant::now());
            (self.handler)(request, n).await
        }
    }

    struct FakeSource {
        ids: Mutex<Vec<String>>,
        target: IdleTarget,
    }

    impl FakeSource {
        fn new(ids: &[&str]) -> Arc<Self> {
            Arc::new(Self {
                ids: Mutex::new(ids.iter().map(|s| s.to_string()).collect()),
                target: IdleTarget {
                    endpoint: ImapEndpoint {
                        host: "imap.example.test".into(),
                        port: 993,
                        security: ImapSecurity::Tls,
                    },
                    credentials: ImapCredentials {
                        username: "user@example.test".into(),
                        password: "unused-in-mock".into(),
                    },
                    mailbox_remote_key: "INBOX".into(),
                },
            })
        }

        fn set_ids(&self, ids: &[&str]) {
            *self.ids.lock().unwrap() = ids.iter().map(|s| s.to_string()).collect();
        }
    }

    #[async_trait]
    impl IdleAccountSource for FakeSource {
        async fn idle_account_ids(&self) -> CoreResult<Vec<String>> {
            Ok(self.ids.lock().unwrap().clone())
        }

        async fn idle_target(&self, account_id: &str) -> CoreResult<Option<IdleTarget>> {
            if self.ids.lock().unwrap().iter().any(|id| id == account_id) {
                Ok(Some(self.target.clone()))
            } else {
                Ok(None)
            }
        }
    }

    struct RecordingExecutor {
        calls: AtomicUsize,
        accounts: Mutex<Vec<String>>,
    }

    impl RecordingExecutor {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                accounts: Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    fn empty_summary(account_id: &str) -> AccountSyncSummary {
        AccountSyncSummary {
            account_id: account_id.to_string(),
            folders_total: 1,
            folders_succeeded: 1,
            folders_failed: 0,
            fetched: 0,
            stored: 0,
            failed_messages: 0,
            results: Vec::new(),
        }
    }

    #[async_trait]
    impl BackgroundSyncExecutor for RecordingExecutor {
        async fn run_account_sync(&self, account_id: &str) -> CoreResult<AccountSyncSummary> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.accounts.lock().unwrap().push(account_id.to_string());
            Ok(empty_summary(account_id))
        }
    }

    fn fast_config() -> IdleWatcherConfig {
        IdleWatcherConfig {
            tick: Duration::from_millis(15),
            max_idle: Duration::from_secs(60),
            poll_timeout: Duration::from_millis(50),
            reconnect_base: Duration::from_millis(20),
            reconnect_max: Duration::from_millis(80),
            wake_gap: Duration::from_secs(120),
        }
    }

    fn trigger(
        executor: Arc<RecordingExecutor>,
        coordinator: Arc<SyncCoordinator>,
    ) -> Arc<dyn IdleSyncTrigger> {
        Arc::new(ExecutorSyncTrigger {
            executor,
            coordinator,
            busy_wait: Duration::from_millis(5),
            max_wait: Duration::from_millis(500),
            notifier: None,
        })
    }

    async fn wait_until<F: Fn() -> bool>(timeout: Duration, cond: F) -> bool {
        let started = Instant::now();
        while started.elapsed() < timeout {
            if cond() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cond()
    }

    fn start_watcher(
        idle: Arc<FakeIdle>,
        source: Arc<FakeSource>,
        executor: Arc<RecordingExecutor>,
        coordinator: Arc<SyncCoordinator>,
    ) -> (Arc<IdleWatcher>, tokio::task::JoinHandle<()>) {
        let watcher = Arc::new(IdleWatcher::new(
            idle,
            source,
            trigger(executor, coordinator),
            fast_config(),
        ));
        assert!(watcher.try_start());
        assert!(!watcher.try_start());
        let handle = tokio::spawn(Arc::clone(&watcher).run());
        (watcher, handle)
    }

    async fn wait_cancel(request: IdleWatchRequest) -> CoreResult<IdleCycleOutcome> {
        while !request.cancel.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(IdleCycleOutcome::Finished { notified: false })
    }

    #[tokio::test]
    async fn server_without_idle_falls_back_and_periodic_sync_keeps_working() {
        let idle = FakeIdle::new(|_req, _n| async { Ok(IdleCycleOutcome::Unsupported) });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            Arc::clone(&source),
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || idle.calls() >= 1).await);
        tokio::time::sleep(Duration::from_millis(150)).await;
        // Одна попытка, без бесконечного цикла переподключений.
        assert_eq!(idle.calls(), 1);
        assert_eq!(executor.calls(), 0);

        // Периодическая синхронизация этапа 8.1 продолжает работать независимо.
        struct Dir(Vec<String>);
        #[async_trait]
        impl SyncAccountDirectory for Dir {
            async fn syncable_accounts(&self) -> CoreResult<Vec<SyncAccount>> {
                Ok(self
                    .0
                    .iter()
                    .map(|id| SyncAccount {
                        id: id.clone(),
                        interval: None,
                    })
                    .collect())
            }
        }
        let manager = Arc::new(BackgroundSyncManager::new(
            Arc::new(Dir(vec!["acc-1".into()])),
            Arc::clone(&executor) as Arc<dyn BackgroundSyncExecutor>,
            coordinator,
            BackgroundSyncConfig {
                tick: Duration::from_millis(10),
                initial_delay: Duration::from_millis(0),
                account_timeout: Duration::from_secs(5),
                retry_base: Duration::from_millis(20),
                retry_max: Duration::from_millis(80),
                resume_stagger: Duration::from_millis(0),
                wake_gap: Duration::from_secs(120),
                min_interval: Duration::from_millis(30),
                max_interval: Duration::from_secs(60),
            },
            None,
        ));
        assert!(manager.try_start());
        let m = Arc::clone(&manager);
        let bg = tokio::spawn(async move { m.run().await });
        assert!(wait_until(Duration::from_secs(2), || executor.calls() >= 1).await);
        manager.request_shutdown();
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), bg).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn notification_triggers_existing_sync_via_coordinator() {
        let idle = FakeIdle::new(|req, n| async move {
            if n == 0 {
                Ok(IdleCycleOutcome::Finished { notified: true })
            } else {
                wait_cancel(req).await
            }
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            source,
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || executor.calls() == 1).await);
        assert_eq!(executor.accounts.lock().unwrap().as_slice(), ["acc-1"]);
        assert!(wait_until(Duration::from_secs(2), || idle.calls() >= 2).await);
        assert_eq!(executor.calls(), 1);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn repeated_notifications_while_sync_busy_are_coalesced() {
        let idle = FakeIdle::new(|req, n| async move {
            if n == 0 {
                Ok(IdleCycleOutcome::Finished { notified: true })
            } else {
                wait_cancel(req).await
            }
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        // Координатор занят другой (ручной/фоновой) синхронизацией.
        let permit = coordinator.try_acquire(SyncSource::Manual).unwrap();
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            source,
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || idle.calls() >= 1).await);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            executor.calls(),
            0,
            "синхронизация не должна идти параллельно"
        );
        drop(permit);
        assert!(wait_until(Duration::from_secs(2), || executor.calls() == 1).await);
        tokio::time::sleep(Duration::from_millis(120)).await;
        // Ровно один дополнительный проход, очереди из повторов нет.
        assert_eq!(executor.calls(), 1);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn trigger_gives_up_when_coordinator_stays_busy() {
        let coordinator = Arc::new(SyncCoordinator::new());
        let executor = RecordingExecutor::new();
        let permit = coordinator.try_acquire(SyncSource::Background).unwrap();
        let trigger = ExecutorSyncTrigger {
            executor: Arc::clone(&executor) as _,
            coordinator: Arc::clone(&coordinator),
            busy_wait: Duration::from_millis(5),
            max_wait: Duration::from_millis(30),
            notifier: None,
        };
        trigger.run_sync("acc-1").await;
        assert_eq!(executor.calls(), 0);
        drop(permit);
        trigger.run_sync("acc-1").await;
        assert_eq!(executor.calls(), 1);
    }

    #[tokio::test]
    async fn reconnect_after_connection_break_then_notification() {
        let idle = FakeIdle::new(|req, n| async move {
            match n {
                0 => Err(CoreError::Connection("imap connection reset".into())),
                1 => Ok(IdleCycleOutcome::Finished { notified: true }),
                _ => wait_cancel(req).await,
            }
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            source,
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || executor.calls() == 1).await);
        assert!(idle.calls() >= 2);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn backoff_grows_and_is_capped() {
        let idle =
            FakeIdle::new(|_req, _n| async { Err(CoreError::Connection("no internet".into())) });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(Arc::clone(&idle), source, executor, coordinator);
        assert!(wait_until(Duration::from_secs(3), || idle.calls() >= 5).await);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        let times = idle.times.lock().unwrap().clone();
        let gaps: Vec<Duration> = times
            .windows(2)
            .map(|w| w[1].duration_since(w[0]))
            .collect();
        assert!(gaps.len() >= 4, "ожидались паузы между попытками: {gaps:?}");
        for pair in gaps.windows(2) {
            assert!(
                pair[1] + Duration::from_millis(15) >= pair[0],
                "пауза не должна уменьшаться: {gaps:?}"
            );
        }
        let last = *gaps.last().unwrap();
        assert!(
            last >= Duration::from_millis(40),
            "backoff должен вырасти: {gaps:?}"
        );
        assert!(
            last <= Duration::from_millis(250),
            "backoff должен быть ограничен: {gaps:?}"
        );
        assert!(
            idle.calls() <= 20,
            "слишком частый reconnect-loop: {}",
            idle.calls()
        );
    }

    #[tokio::test]
    async fn stop_account_cancels_running_idle_and_no_more_cycles() {
        let idle = FakeIdle::new(|req, _n| async move { wait_cancel(req).await });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            source,
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || idle.calls() == 1).await);
        watcher.stop_account("acc-1");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            idle.calls(),
            1,
            "после остановки аккаунта циклы не запускаются"
        );
        assert_eq!(executor.calls(), 0);
        // Общий цикл watcher'а продолжает работать до shutdown.
        watcher.request_shutdown();
        let joined = tokio::time::timeout(Duration::from_secs(2), handle).await;
        assert!(joined.is_ok());
    }

    #[tokio::test]
    async fn disabled_account_is_stopped_by_reconcile() {
        let idle = FakeIdle::new(|req, _n| async move { wait_cancel(req).await });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            Arc::clone(&source),
            executor,
            coordinator,
        );
        assert!(wait_until(Duration::from_secs(2), || idle.calls() == 1).await);
        source.set_ids(&[]);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(idle.calls(), 1);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }

    #[tokio::test]
    async fn shutdown_finishes_watcher_and_cancels_idle_cycle() {
        let cancel_seen = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&cancel_seen);
        let idle = FakeIdle::new(move |req, _n| {
            let seen = Arc::clone(&seen);
            async move {
                while !req.cancel.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                seen.store(true, Ordering::SeqCst);
                Ok(IdleCycleOutcome::Finished { notified: false })
            }
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(idle, source, executor, coordinator);
        tokio::time::sleep(Duration::from_millis(40)).await;
        watcher.request_shutdown();
        let joined = tokio::time::timeout(Duration::from_secs(2), handle).await;
        assert!(joined.is_ok(), "watcher должен завершиться после shutdown");
        assert!(
            wait_until(Duration::from_secs(2), || cancel_seen
                .load(Ordering::SeqCst))
            .await
        );
    }

    #[tokio::test]
    async fn authentication_error_backs_off_without_tight_loop() {
        let idle = FakeIdle::new(|_req, _n| async {
            Err(CoreError::Authentication("invalid credentials".into()))
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(Arc::clone(&idle), source, executor, coordinator);
        assert!(wait_until(Duration::from_secs(2), || idle.calls() >= 2).await);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        let times = idle.times.lock().unwrap().clone();
        assert!(
            times.len() <= 6,
            "ошибка аутентификации не должна крутить быстрый цикл"
        );
        if times.len() >= 2 {
            let gap = times[1].duration_since(times[0]);
            assert!(
                gap >= Duration::from_millis(30),
                "пауза перед повтором: {gap:?}"
            );
        }
    }

    #[tokio::test]
    async fn idle_cycle_end_without_notification_restarts_without_sync() {
        let idle = FakeIdle::new(|req, n| async move {
            if n == 0 {
                Ok(IdleCycleOutcome::Finished { notified: false })
            } else {
                wait_cancel(req).await
            }
        });
        let source = FakeSource::new(&["acc-1"]);
        let executor = RecordingExecutor::new();
        let coordinator = Arc::new(SyncCoordinator::new());
        let (watcher, handle) = start_watcher(
            Arc::clone(&idle),
            source,
            Arc::clone(&executor),
            Arc::clone(&coordinator),
        );
        assert!(wait_until(Duration::from_secs(2), || idle.calls() >= 2).await);
        assert_eq!(executor.calls(), 0);
        watcher.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    }
}

// ===== Этап 8.3: уведомления о новых входящих письмах =====

use rustmail_core::ports::imap::FetchedMessage;
use rustmail_core::services::notifications::{NewMailEvent, NewMailNotifier, NewMailSink};

struct RecordingSink {
    events: Mutex<Vec<NewMailEvent>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl NewMailSink for RecordingSink {
    async fn show(&self, event: NewMailEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

struct FailingSink;

#[async_trait]
impl NewMailSink for FailingSink {
    async fn show(&self, _event: NewMailEvent) -> Result<(), String> {
        Err("системные уведомления недоступны".into())
    }
}

fn old_unread_message(uid: u32) -> FetchedMessage {
    let raw = String::from_utf8(raw_message(uid).to_vec())
        .unwrap()
        .replacen(
            "Subject: Письмо",
            "Date: Mon, 01 Jan 2024 00:00:00 +0000\r\nSubject: Письмо",
            1,
        )
        .into_bytes();
    FetchedMessage {
        uid,
        flags: Vec::new(),
        raw,
    }
}

async fn seed_inbox(
    env: &TempEnv,
    id: &str,
) -> (rustmail_core::adapters::sqlite::AccountRecord, i64) {
    let accounts = rustmail_core::adapters::sqlite::AccountRepo::new(env.pool.clone());
    let account = accounts.create(&common::sample_account(id)).await.unwrap();
    let mailboxes = rustmail_core::adapters::sqlite::MailboxRepo::new(env.pool.clone());
    let mut new_mailbox = common::sample_mailbox(&account.id, "INBOX");
    new_mailbox.role = MailboxRole::Inbox.as_str().to_string();
    let inbox = mailboxes.create(&new_mailbox).await.unwrap();
    (account, inbox.id)
}

#[tokio::test]
async fn notifications_only_for_new_inbox_mail_after_initial_sync() {
    let env = TempEnv::new("notifications").await;
    let (account, _inbox) = seed_inbox(&env, "notif").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![unread_message(10)]));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox)];
    }
    let sink = RecordingSink::new();
    let service = service(&env, &account, fetcher.clone())
        .with_notifications(Arc::new(NewMailNotifier::new(sink.clone())));

    // Первичная загрузка почты не уведомляет.
    let summary = service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.stored, 1);
    assert!(sink.events.lock().unwrap().is_empty());

    // Новое непрочитанное письмо после инкрементальной синхронизации.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcomes.insert(
            "INBOX".into(),
            outcome(1, 12, vec![unread_message(10), unread_message(11)]),
        );
    }
    service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    {
        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].new_count, 1);
        assert_eq!(events[0].account_id, account.id);
        assert_eq!(events[0].account_email, "notif@example.com");
        // Уведомление не раскрывает содержимое письма.
        assert!(!events[0].body().contains("Письмо"));
        assert!(!events[0].body().contains("alice@example.com"));
    }

    // Пересечение фоновой синхронизации и IDLE: то же письмо не уведомляет.
    service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    assert_eq!(sink.events.lock().unwrap().len(), 1);

    // Ручная синхронизация не уведомляет вообще.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcomes.insert(
            "INBOX".into(),
            outcome(
                1,
                13,
                vec![unread_message(10), unread_message(11), unread_message(12)],
            ),
        );
    }
    let manual = service.sync_account(&account.id, |_| {}).await.unwrap();
    assert_eq!(manual.stored, 1);
    assert_eq!(sink.events.lock().unwrap().len(), 1);

    // Прочитанное письмо не уведомляет.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcomes.insert(
            "INBOX".into(),
            outcome(
                1,
                14,
                vec![
                    unread_message(10),
                    unread_message(11),
                    unread_message(12),
                    message(13),
                ],
            ),
        );
    }
    service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    assert_eq!(sink.events.lock().unwrap().len(), 1);

    // Старое письмо (догрузка архива) не уведомляет.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcomes.insert(
            "INBOX".into(),
            outcome(
                1,
                15,
                vec![
                    unread_message(10),
                    unread_message(11),
                    unread_message(12),
                    message(13),
                    old_unread_message(14),
                ],
            ),
        );
    }
    let old = service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    assert_eq!(old.stored, 1);
    assert_eq!(sink.events.lock().unwrap().len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn notification_failure_does_not_break_sync() {
    let env = TempEnv::new("notifications-error").await;
    let (account, _inbox) = seed_inbox(&env, "notif-err").await;
    let fetcher = fetcher_with(outcome(1, 11, vec![unread_message(10)]));
    {
        let mut state = fetcher.state.lock().unwrap();
        state.remote_mailboxes = vec![remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox)];
    }
    let service = service(&env, &account, fetcher.clone())
        .with_notifications(Arc::new(NewMailNotifier::new(Arc::new(FailingSink))));

    service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();

    // Показ уведомления падает, но письмо сохраняется и курсор двигается.
    {
        let mut state = fetcher.state.lock().unwrap();
        state.outcomes.insert(
            "INBOX".into(),
            outcome(1, 12, vec![unread_message(10), unread_message(11)]),
        );
    }
    let summary = service
        .sync_account_notifying(&account.id, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.stored, 1);
    assert_eq!(summary.folders_failed, 0);
    let mailboxes = rustmail_core::adapters::sqlite::MailboxRepo::new(env.pool.clone());
    let all = mailboxes.list_by_account(&account.id).await.unwrap();
    let inbox = all
        .into_iter()
        .find(|m| m.remote_key == "INBOX")
        .expect("INBOX должен существовать");
    assert_eq!(inbox.last_uid, Some(11));

    env.cleanup().await;
}

#[tokio::test]
async fn notifications_are_independent_per_account() {
    let env = TempEnv::new("notifications-multi").await;
    let (account_a, _inbox_a) = seed_inbox(&env, "notif-a").await;
    let (account_b, _inbox_b) = seed_inbox(&env, "notif-b").await;

    let fetcher_a = fetcher_with(outcome(1, 11, vec![unread_message(10)]));
    let fetcher_b = fetcher_with(outcome(1, 21, vec![unread_message(20)]));
    for fetcher in [&fetcher_a, &fetcher_b] {
        fetcher.state.lock().unwrap().remote_mailboxes =
            vec![remote_mailbox("INBOX", "INBOX", MailboxRole::Inbox)];
    }
    let sink = RecordingSink::new();
    let notifier = Arc::new(NewMailNotifier::new(sink.clone()));
    let service_a =
        service(&env, &account_a, fetcher_a.clone()).with_notifications(notifier.clone());
    let service_b =
        service(&env, &account_b, fetcher_b.clone()).with_notifications(notifier.clone());

    // Первичная синхронизация обоих аккаунтов не уведомляет.
    service_a
        .sync_account_notifying(&account_a.id, |_| {})
        .await
        .unwrap();
    service_b
        .sync_account_notifying(&account_b.id, |_| {})
        .await
        .unwrap();
    assert!(sink.events.lock().unwrap().is_empty());

    // Новое письмо в первом аккаунте уведомляет только его.
    fetcher_a.state.lock().unwrap().outcomes.insert(
        "INBOX".into(),
        outcome(1, 12, vec![unread_message(10), unread_message(11)]),
    );
    service_a
        .sync_account_notifying(&account_a.id, |_| {})
        .await
        .unwrap();
    {
        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].account_id, account_a.id);
        assert_eq!(events[0].new_count, 1);
    }

    // Новое письмо во втором аккаунте уведомляет отдельно, даже с тем же UID.
    fetcher_b.state.lock().unwrap().outcomes.insert(
        "INBOX".into(),
        outcome(1, 22, vec![unread_message(20), unread_message(21)]),
    );
    service_b
        .sync_account_notifying(&account_b.id, |_| {})
        .await
        .unwrap();
    {
        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].account_id, account_b.id);
        assert_eq!(events[1].new_count, 1);
    }

    // Повторная синхронизация обоих аккаунтов не создаёт дубликатов.
    service_a
        .sync_account_notifying(&account_a.id, |_| {})
        .await
        .unwrap();
    service_b
        .sync_account_notifying(&account_b.id, |_| {})
        .await
        .unwrap();
    assert_eq!(sink.events.lock().unwrap().len(), 2);

    env.cleanup().await;
}
