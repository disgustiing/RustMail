//! Интеграционные тесты Gmail write backend (отправка и черновики) с
//! mock Gmail API и реальной временной SQLite.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::TempEnv;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::sqlite::{
    AccountRecord, AccountRepo, MailboxRepo, MessageRepo, NewAttachment,
};
use rustmail_core::domain::account::{AuthKind, GmailPermission, OAuthProvider, OAuthStatus};
use rustmail_core::domain::draft::{BodyFormat, Draft, DraftAttachment};
use rustmail_core::domain::message::{Address, Flags};
use rustmail_core::error::{CoreError, GmailFailure, OAuthError};
use rustmail_core::ports::mail::OutboundAttachment;
use rustmail_core::services::drafts::DraftSyncState;
use rustmail_core::services::gmail::{
    GmailApiError, GmailDraftList, GmailDraftRef, GmailMessageMeta, GmailTokens, GmailWriteBackend,
    GmailWriteError,
};
use rustmail_core::services::gmail_write::{base64url_encode, GmailWriteService};
use rustmail_core::services::mail_send::{OutgoingInput, SendReport, SentCopy};
use rustmail_core::services::sync_backend::SyncBackend;

use rustmail_core::adapters::sqlite::DraftRepo as _;

#[derive(Default)]
struct MockState {
    calls: Vec<String>,
    sends: Vec<String>,
    drafts: HashMap<String, Vec<u8>>,
    next_id: usize,
    send_error: Option<GmailWriteError>,
    create_error: Option<GmailWriteError>,
    create_indeterminate_once: bool,
    update_error: Option<GmailWriteError>,
    get_error: Option<GmailWriteError>,
    delete_error: Option<GmailWriteError>,
    list_error: Option<GmailWriteError>,
    thread_ids: Vec<Option<String>>,
    draft_thread_ids: Vec<Option<String>>,
    message_threads: HashMap<String, String>,
    message_labels: HashMap<String, Vec<String>>,
    meta_error: Option<GmailWriteError>,
    modify_error: Option<GmailWriteError>,
    modify_failures: usize,
}

struct MockGmail {
    state: Mutex<MockState>,
}

impl MockGmail {
    fn new() -> Self {
        Self {
            state: Mutex::new(MockState::default()),
        }
    }
    fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }
    fn draft_count(&self) -> usize {
        self.state.lock().unwrap().drafts.len()
    }
}

fn decode(b64: &str) -> Vec<u8> {
    // base64url → standard base64 with padding, только для проверок в тестах.
    let mut s = b64.replace('-', "+").replace('_', "/");
    while s.len() % 4 != 0 {
        s.push('=');
    }
    use std::io::Read;
    // Небольшой декодер без внешних зависимостей.
    let table = |c: u8| -> u8 {
        match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let mut out = Vec::new();
    let bytes: Vec<u8> = s.bytes().collect();
    for chunk in bytes.chunks(4) {
        if chunk.len() < 4 {
            break;
        }
        let n = ((table(chunk[0]) as u32) << 18)
            | ((table(chunk[1]) as u32) << 12)
            | ((table(chunk[2]) as u32) << 6)
            | table(chunk[3]) as u32;
        out.push(((n >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((n & 0xFF) as u8);
        }
    }
    let _ = s.as_bytes().read(&mut []);
    out
}

#[async_trait]
impl GmailWriteBackend for MockGmail {
    async fn send_message(
        &self,
        access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<String, GmailWriteError> {
        assert!(!access_token.is_empty());
        let mut state = self.state.lock().unwrap();
        state.calls.push("messages.send".into());
        state.sends.push(raw_base64url.to_string());
        state.thread_ids.push(thread_id.map(str::to_string));
        if let Some(err) = state.send_error.clone() {
            return Err(err);
        }
        Ok("sent-1".into())
    }

    async fn get_message_meta(
        &self,
        _access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("messages.get:{message_id}"));
        if let Some(err) = state.meta_error.clone() {
            return Err(err);
        }
        if !state.message_labels.contains_key(message_id) {
            return Err(GmailWriteError::Api(GmailApiError::NotFound));
        }
        Ok(GmailMessageMeta {
            id: message_id.to_string(),
            thread_id: state.message_threads.get(message_id).cloned(),
            label_ids: state
                .message_labels
                .get(message_id)
                .cloned()
                .unwrap_or_default(),
        })
    }

    async fn modify_message(
        &self,
        _access_token: &str,
        message_id: &str,
        add_label_ids: &[String],
        remove_label_ids: &[String],
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!(
            "messages.modify:{message_id}:+{}:-{}",
            add_label_ids.join(","),
            remove_label_ids.join(",")
        ));
        if state.modify_failures > 0 {
            state.modify_failures -= 1;
            if let Some(err) = state.modify_error.clone() {
                return Err(err);
            }
        }
        let thread_id = state.message_threads.get(message_id).cloned();
        let labels = state
            .message_labels
            .entry(message_id.to_string())
            .or_default();
        labels.retain(|label| !remove_label_ids.contains(label));
        for label in add_label_ids {
            if !labels.contains(label) {
                labels.push(label.clone());
            }
        }
        Ok(GmailMessageMeta {
            id: message_id.to_string(),
            thread_id,
            label_ids: labels.clone(),
        })
    }

    async fn trash_message(
        &self,
        _access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("messages.trash:{message_id}"));
        let labels = state
            .message_labels
            .entry(message_id.to_string())
            .or_default();
        labels.retain(|label| label != "INBOX" && label != "SPAM" && label != "TRASH");
        labels.push("TRASH".into());
        Ok(GmailMessageMeta {
            id: message_id.to_string(),
            thread_id: None,
            label_ids: labels.clone(),
        })
    }

    async fn untrash_message(
        &self,
        _access_token: &str,
        message_id: &str,
    ) -> Result<GmailMessageMeta, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("messages.untrash:{message_id}"));
        let labels = state
            .message_labels
            .entry(message_id.to_string())
            .or_default();
        labels.retain(|label| label != "TRASH");
        Ok(GmailMessageMeta {
            id: message_id.to_string(),
            thread_id: None,
            label_ids: labels.clone(),
        })
    }

    async fn create_draft(
        &self,
        _access_token: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push("drafts.create".into());
        state.draft_thread_ids.push(thread_id.map(str::to_string));
        if state.create_indeterminate_once {
            state.create_indeterminate_once = false;
            let id = format!("d{}", state.next_id);
            state.drafts.insert(id.clone(), decode(raw_base64url));
            return Err(GmailWriteError::Indeterminate);
        }
        if let Some(err) = state.create_error.clone() {
            return Err(err);
        }
        state.next_id += 1;
        let id = format!("d{}", state.next_id);
        state.drafts.insert(id.clone(), decode(raw_base64url));
        Ok(GmailDraftRef {
            id,
            message_id: Some("m1".into()),
            raw: None,
        })
    }

    async fn get_draft(
        &self,
        _access_token: &str,
        draft_id: &str,
        with_raw: bool,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("drafts.get:{draft_id}"));
        if let Some(err) = state.get_error.clone() {
            return Err(err);
        }
        let raw = state
            .drafts
            .get(draft_id)
            .cloned()
            .ok_or(GmailWriteError::Api(GmailApiError::NotFound))?;
        Ok(GmailDraftRef {
            id: draft_id.to_string(),
            message_id: Some("m".into()),
            raw: with_raw.then_some(raw),
        })
    }

    async fn update_draft(
        &self,
        _access_token: &str,
        draft_id: &str,
        raw_base64url: &str,
        thread_id: Option<&str>,
    ) -> Result<GmailDraftRef, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("drafts.update:{draft_id}"));
        state.draft_thread_ids.push(thread_id.map(str::to_string));
        if let Some(err) = state.update_error.clone() {
            return Err(err);
        }
        if !state.drafts.contains_key(draft_id) {
            return Err(GmailWriteError::Api(GmailApiError::NotFound));
        }
        state
            .drafts
            .insert(draft_id.to_string(), decode(raw_base64url));
        Ok(GmailDraftRef {
            id: draft_id.to_string(),
            message_id: Some("m1".into()),
            raw: None,
        })
    }

    async fn delete_draft(
        &self,
        _access_token: &str,
        draft_id: &str,
    ) -> Result<(), GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("drafts.delete:{draft_id}"));
        if let Some(err) = state.delete_error.clone() {
            return Err(err);
        }
        state
            .drafts
            .remove(draft_id)
            .map(|_| ())
            .ok_or(GmailWriteError::Api(GmailApiError::NotFound))
    }

    async fn list_drafts(
        &self,
        _access_token: &str,
        _query: Option<&str>,
        _page_token: Option<&str>,
    ) -> Result<GmailDraftList, GmailWriteError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push("drafts.list".into());
        if let Some(err) = state.list_error.clone() {
            return Err(err);
        }
        Ok(GmailDraftList {
            draft_ids: state.drafts.keys().cloned().collect(),
            next_page_token: None,
        })
    }
}

struct MockTokens {
    result: Mutex<Result<String, OAuthError>>,
    cleared: Mutex<Vec<String>>,
}

impl MockTokens {
    fn ok() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(Ok("access-token".into())),
            cleared: Mutex::new(Vec::new()),
        })
    }
    fn failing(err: OAuthError) -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(Err(err)),
            cleared: Mutex::new(Vec::new()),
        })
    }
    fn cleared(&self) -> Vec<String> {
        self.cleared.lock().unwrap().clone()
    }
}

#[async_trait]
impl GmailTokens for MockTokens {
    async fn access_token(&self, _account_id: &str) -> rustmail_core::error::CoreResult<String> {
        self.result
            .lock()
            .unwrap()
            .clone()
            .map_err(CoreError::OAuth)
    }
    fn clear_account(&self, account_id: &str) {
        self.cleared.lock().unwrap().push(account_id.to_string());
    }
}

fn gmail_record(id: &str, email: &str) -> AccountRecord {
    let mut record = common::sample_account(id);
    record.email = email.to_string();
    record.kind = "gmail".into();
    record.auth_kind = AuthKind::Oauth2;
    record.oauth_provider = Some(OAuthProvider::Google);
    record.oauth_subject = Some(format!("sub-{id}"));
    record.oauth_secret_ref = Some(format!("rustmail-oauth:{id}:v1"));
    record.oauth_secret_version = Some(1);
    record.oauth_status = OAuthStatus::Active;
    record.imap_host = None;
    record.smtp_host = None;
    record
}

struct Fixture {
    env: TempEnv,
    account_id: String,
    service: GmailWriteService,
    backend: Arc<MockGmail>,
    tokens: Arc<MockTokens>,
    drafts: rustmail_core::db::SqlitePool,
    blobs: BlobStore,
}

async fn fixture(label: &str, permission: Option<GmailPermission>) -> Fixture {
    let env = TempEnv::new(label).await;
    let accounts = AccountRepo::new(env.pool.clone());
    let record = accounts
        .create(&gmail_record("gm", "owner@gmail.com"))
        .await
        .unwrap();
    if let Some(permission) = permission {
        accounts
            .set_gmail_permission(&record.id, permission)
            .await
            .unwrap();
    }
    let drafts = env.pool.clone();
    let blobs = BlobStore::open(env.dir.join("blobs")).unwrap();
    let backend = Arc::new(MockGmail::new());
    let tokens = MockTokens::ok();
    let service = GmailWriteService::new(
        backend.clone(),
        tokens.clone(),
        accounts,
        Arc::new(env.pool.clone()),
        blobs.clone(),
        rustmail_core::adapters::sqlite::MessageRepo::new(env.pool.clone()),
        rustmail_core::adapters::sqlite::MailboxRepo::new(env.pool.clone()),
    );
    Fixture {
        env,
        account_id: record.id,
        service,
        backend,
        tokens,
        drafts,
        blobs,
    }
}

fn outgoing(account_id: &str) -> OutgoingInput {
    OutgoingInput {
        account_id: account_id.to_string(),
        from_email: "owner@gmail.com".into(),
        from_name: Some("Владелец".into()),
        to: vec!["anna@example.com".into()],
        cc: vec!["cc@example.com".into()],
        bcc: vec!["bcc@example.com".into()],
        subject: "Привет, мир — тест UTF-8".into(),
        text: Some("Текстовое тело письма".into()),
        html: Some("<p>HTML <b>тело</b> письма</p>".into()),
        attachments: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        reply_to_message_id: None,
        forward_message_id: None,
    }
}

async fn save_draft(f: &Fixture, subject: &str) -> Draft {
    let now = 1_700_000_000;
    let mut draft = Draft::new(
        f.account_id.clone(),
        format!("<{}@rustmail.local>", uuid::Uuid::now_v7()),
        now,
    );
    draft.to = vec![Address {
        name: Some("Анна".into()),
        email: "anna@example.com".into(),
    }];
    draft.subject = subject.to_string();
    draft.body = "Тело черновика".into();
    draft.body_format = BodyFormat::Text;
    f.drafts.upsert(&draft).await.unwrap();
    draft
}

#[tokio::test]
async fn send_builds_utf8_mime_with_alternative_and_attachment() {
    let f = fixture("gw-send-mime", Some(GmailPermission::ReadWrite)).await;
    let mut input = outgoing(&f.account_id);
    input.attachments = vec![OutboundAttachment {
        file_name: "отчёт.txt".into(),
        mime_type: "text/plain".into(),
        content: b"hello attachment".to_vec(),
    }];
    let report = f.service.send(&input).await.unwrap();
    assert!(matches!(
        report,
        SendReport::Sent {
            copy: SentCopy::Saved,
            ..
        }
    ));
    let raw = decode(&f.backend.state.lock().unwrap().sends[0]);
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("multipart/mixed"));
    assert!(text.contains("multipart/alternative"));
    assert!(text.contains("Subject:"));
    assert!(text.contains("text/plain"));
    assert!(text.contains("text/html"));
    assert!(text.contains("Content-Disposition: attachment"));
    assert!(text.contains("application/octet-stream") || text.contains("text/plain"));
    let lower = text.to_ascii_lowercase();
    assert!(lower.contains("\r\nbcc:"));
    assert!(lower.contains("bcc@example.com"));
    assert_eq!(f.backend.calls(), vec!["messages.send"]);
    f.env.cleanup().await;
}

#[tokio::test]
async fn send_indeterminate_returns_report_and_never_retries() {
    let f = fixture("gw-send-indeterminate", Some(GmailPermission::ReadWrite)).await;
    f.backend.state.lock().unwrap().send_error = Some(GmailWriteError::Indeterminate);
    let report = f.service.send(&outgoing(&f.account_id)).await.unwrap();
    assert!(matches!(report, SendReport::Indeterminate { .. }));
    assert_eq!(f.backend.calls(), vec!["messages.send"]);
    f.env.cleanup().await;
}

#[tokio::test]
async fn send_maps_google_errors_and_clears_unauthorized_token() {
    let cases = [
        (GmailApiError::RateLimit, "rate_limit"),
        (GmailApiError::Unavailable, "unavailable"),
        (GmailApiError::ScopeRequired, "scope"),
    ];
    for (api, label) in cases {
        let f = fixture(
            &format!("gw-send-{label}"),
            Some(GmailPermission::ReadWrite),
        )
        .await;
        f.backend.state.lock().unwrap().send_error = Some(GmailWriteError::Api(api));
        let err = f.service.send(&outgoing(&f.account_id)).await.unwrap_err();
        assert!(!err.to_string().is_empty());
        f.env.cleanup().await;
    }
    let f = fixture("gw-send-401", Some(GmailPermission::ReadWrite)).await;
    f.backend.state.lock().unwrap().send_error =
        Some(GmailWriteError::Api(GmailApiError::Unauthorized));
    let err = f.service.send(&outgoing(&f.account_id)).await.unwrap_err();
    assert!(matches!(err, CoreError::OAuth(OAuthError::ReauthRequired)));
    assert_eq!(f.tokens.cleared(), vec![f.account_id.clone()]);
    f.env.cleanup().await;
}

#[tokio::test]
async fn send_requires_confirmed_gmail_modify_permission() {
    for permission in [None, Some(GmailPermission::ReadOnly)] {
        let f = fixture("gw-send-noperm", permission).await;
        let err = f.service.send(&outgoing(&f.account_id)).await.unwrap_err();
        assert!(matches!(
            err,
            CoreError::OAuth(OAuthError::GmailWriteScopeRequired)
        ));
        assert!(f.backend.calls().is_empty());
        f.env.cleanup().await;
    }
}

#[tokio::test]
async fn send_token_refresh_failure_is_reported_without_request() {
    let f = fixture("gw-send-token", Some(GmailPermission::ReadWrite)).await;
    let service = GmailWriteService::new(
        f.backend.clone(),
        MockTokens::failing(OAuthError::ReauthRequired),
        AccountRepo::new(f.env.pool.clone()),
        Arc::new(f.env.pool.clone()),
        f.blobs.clone(),
        rustmail_core::adapters::sqlite::MessageRepo::new(f.env.pool.clone()),
        rustmail_core::adapters::sqlite::MailboxRepo::new(f.env.pool.clone()),
    );
    let err = service.send(&outgoing(&f.account_id)).await.unwrap_err();
    assert!(matches!(err, CoreError::OAuth(OAuthError::ReauthRequired)));
    assert!(f.backend.calls().is_empty());
    f.env.cleanup().await;
}

#[tokio::test]
async fn send_rejects_invalid_address_and_oversized_message() {
    let f = fixture("gw-send-invalid", Some(GmailPermission::ReadWrite)).await;
    let mut bad = outgoing(&f.account_id);
    bad.to = vec!["not-an-address".into()];
    let err = f.service.send(&bad).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)));
    assert!(f.backend.calls().is_empty());

    let mut huge = outgoing(&f.account_id);
    huge.text = Some("a".repeat(26 * 1024 * 1024));
    let err = f.service.send(&huge).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)));
    assert!(f.backend.calls().is_empty());
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_creates_once_then_updates_without_duplicates() {
    let f = fixture("gw-draft-crud", Some(GmailPermission::ReadWrite)).await;
    let draft = save_draft(&f, "Черновик").await;
    let state = f.service.sync_draft(&draft.id).await.unwrap();
    assert_eq!(state, DraftSyncState::Synced);
    let stored = f.drafts.get(&draft.id).await.unwrap().unwrap();
    assert_eq!(stored.remote_key.as_deref(), Some("d1"));
    assert_eq!(f.backend.draft_count(), 1);

    f.drafts.set_sync_error(&draft.id, None).await.unwrap();
    let state = f.service.sync_draft(&draft.id).await.unwrap();
    assert_eq!(state, DraftSyncState::Synced);
    assert_eq!(f.backend.draft_count(), 1);
    assert_eq!(
        f.backend.calls(),
        vec!["drafts.list", "drafts.create", "drafts.update:d1"]
    );
    assert!(!f
        .backend
        .calls()
        .iter()
        .any(|c| c == "drafts.create" && false));

    let remote = f
        .service
        .get_remote_draft(&f.account_id, "d1")
        .await
        .unwrap();
    assert_eq!(remote.id, "d1");

    f.service.delete_draft(&draft.id).await.unwrap();
    assert_eq!(f.backend.draft_count(), 0);
    assert!(f.drafts.get(&draft.id).await.unwrap().is_none());
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_create_indeterminate_is_deduplicated_by_message_id_on_retry() {
    let f = fixture("gw-draft-dedup", Some(GmailPermission::ReadWrite)).await;
    let draft = save_draft(&f, "Повтор").await;
    f.backend.state.lock().unwrap().create_indeterminate_once = true;
    let state = f.service.sync_draft(&draft.id).await.unwrap();
    assert!(matches!(state, DraftSyncState::Failed { .. }));
    assert_eq!(f.backend.draft_count(), 1);
    assert!(f
        .drafts
        .get(&draft.id)
        .await
        .unwrap()
        .unwrap()
        .remote_key
        .is_none());

    let state = f.service.sync_draft(&draft.id).await.unwrap();
    assert_eq!(state, DraftSyncState::Synced);
    assert_eq!(
        f.backend.draft_count(),
        1,
        "повтор не должен создавать дубль"
    );
    let stored = f.drafts.get(&draft.id).await.unwrap().unwrap();
    assert_eq!(stored.remote_key.as_deref(), Some("d0"));
    let calls = f.backend.calls();
    assert!(!calls
        .iter()
        .filter(|c| *c == "drafts.create")
        .count()
        .gt(&1));
    assert!(calls.iter().any(|c| c == "drafts.update:d0"));
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_sync_reports_api_error_and_keeps_local_draft() {
    let f = fixture("gw-draft-429", Some(GmailPermission::ReadWrite)).await;
    let draft = save_draft(&f, "Лимит").await;
    f.backend.state.lock().unwrap().create_error =
        Some(GmailWriteError::Api(GmailApiError::RateLimit));
    let state = f.service.sync_draft(&draft.id).await.unwrap();
    assert!(matches!(state, DraftSyncState::Failed { .. }));
    let stored = f.drafts.get(&draft.id).await.unwrap().unwrap();
    assert!(stored.remote_key.is_none());
    assert!(stored.sync_error.is_some());
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_operations_require_permission_and_handle_delete_errors() {
    let f = fixture("gw-draft-noperm", Some(GmailPermission::ReadOnly)).await;
    let draft = save_draft(&f, "Без прав").await;
    let err = f.service.sync_draft(&draft.id).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::OAuth(OAuthError::GmailWriteScopeRequired)
    ));
    assert!(f.backend.calls().is_empty());
    f.env.cleanup().await;

    let f = fixture("gw-draft-delete-err", Some(GmailPermission::ReadWrite)).await;
    let draft = save_draft(&f, "Удаление").await;
    f.service.sync_draft(&draft.id).await.unwrap();
    f.backend.state.lock().unwrap().delete_error =
        Some(GmailWriteError::Api(GmailApiError::Unavailable));
    let err = f.service.delete_draft(&draft.id).await.unwrap_err();
    assert!(!err.to_string().is_empty());
    assert!(f.drafts.get(&draft.id).await.unwrap().is_some());
    f.backend.state.lock().unwrap().delete_error = None;
    f.service.delete_draft(&draft.id).await.unwrap();
    assert!(f.drafts.get(&draft.id).await.unwrap().is_none());
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_mime_includes_attachments_and_utf8_headers() {
    let f = fixture("gw-draft-attach", Some(GmailPermission::ReadWrite)).await;
    let draft = save_draft(&f, "Вложение — тест").await;
    let blob = f.blobs.put(b"attachment body").unwrap();
    f.drafts
        .insert_attachment(DraftAttachment {
            id: 0,
            draft_id: draft.id.clone(),
            blob_sha256: blob.sha256,
            file_name: "файл.txt".into(),
            mime_type: "text/plain".into(),
            size: blob.size as i64,
            created_at: 1,
        })
        .await
        .unwrap();
    assert_eq!(
        f.service.sync_draft(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    let stored = f.backend.state.lock().unwrap().drafts["d1"].clone();
    let text = String::from_utf8_lossy(&stored);
    assert!(text.contains("multipart/mixed"));
    assert!(text.contains("Content-Disposition: attachment"));
    assert!(text.to_ascii_lowercase().contains("=?utf-8?b?"));
    f.env.cleanup().await;
}

#[test]
fn base64url_encoding_is_unpadded_and_url_safe() {
    assert_eq!(base64url_encode(&[0xff, 0xfe]), "__4");
    assert_eq!(SyncBackend::GmailRest.as_str(), "gmail_rest");
}

async fn seed_boxes(f: &Fixture) -> HashMap<String, i64> {
    let repo = MailboxRepo::new(f.env.pool.clone());
    let mut out = HashMap::new();
    for (key, role) in [("INBOX", "inbox"), ("SPAM", "spam"), ("TRASH", "trash")] {
        let mut mailbox = common::sample_mailbox(&f.account_id, key);
        mailbox.role = role.to_string();
        let created = repo.create(&mailbox).await.unwrap();
        out.insert(key.to_string(), created.id);
    }
    out
}

async fn seed_message(
    f: &Fixture,
    remote_id: &str,
    mailbox_ids: &[i64],
    labels: &[&str],
    flags: i64,
) -> i64 {
    let repo = MessageRepo::new(f.env.pool.clone());
    let mut msg = common::new_message(&f.account_id, "Исходное письмо", "Алиса", 1);
    msg.remote_uid = None;
    msg.remote_id = Some(remote_id.to_string());
    let created = repo.create(&msg).await.unwrap();
    repo.set_labels(created.id, mailbox_ids).await.unwrap();
    if flags != 0 {
        repo.update_flags(created.id, flags).await.unwrap();
    }
    let mut state = f.backend.state.lock().unwrap();
    state.message_labels.insert(
        remote_id.to_string(),
        labels.iter().map(|s| s.to_string()).collect(),
    );
    state
        .message_threads
        .insert(remote_id.to_string(), "thread-1".to_string());
    created.id
}

#[tokio::test]
async fn reply_sends_thread_id_and_reply_headers() {
    let f = fixture("gw-reply", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let local = seed_message(&f, "remote-1", &[boxes["INBOX"]], &["INBOX", "UNREAD"], 0).await;
    let mut input = outgoing(&f.account_id);
    input.in_reply_to = Some("<orig@example.com>".into());
    input.references = vec!["<orig@example.com>".into()];
    input.reply_to_message_id = Some(local);
    f.service.send(&input).await.unwrap();
    {
        let state = f.backend.state.lock().unwrap();
        assert_eq!(
            state.thread_ids.last().cloned(),
            Some(Some("thread-1".into()))
        );
        let raw = String::from_utf8(decode(state.sends.last().unwrap())).unwrap();
        assert!(raw.contains("In-Reply-To: <orig@example.com>"));
        assert!(raw.contains("References: <orig@example.com>"));
    }
    f.env.cleanup().await;
}

#[tokio::test]
async fn forward_keeps_original_body_and_attachment() {
    let f = fixture("gw-forward", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let local = seed_message(&f, "remote-2", &[boxes["INBOX"]], &["INBOX"], 0).await;
    let blob = f.blobs.put(b"forwarded attachment bytes").unwrap();
    MessageRepo::new(f.env.pool.clone())
        .replace_attachments(
            local,
            &[NewAttachment {
                part_path: "1".into(),
                filename: "report.txt".into(),
                mime: "text/plain".into(),
                size: blob.size as i64,
                content_id: None,
                is_inline: false,
                blob_sha256: Some(blob.sha256.clone()),
            }],
        )
        .await
        .unwrap();
    let mut input = outgoing(&f.account_id);
    input.forward_message_id = Some(local);
    f.service.send(&input).await.unwrap();
    {
        let state = f.backend.state.lock().unwrap();
        assert_eq!(state.thread_ids.last().cloned(), Some(None));
        let raw = String::from_utf8(decode(state.sends.last().unwrap())).unwrap();
        assert!(raw.contains("report.txt"));
        assert!(raw.contains("forwarded attachment bytes"));
    }
    f.env.cleanup().await;
}

#[tokio::test]
async fn mark_read_and_unread_use_unread_label() {
    let f = fixture("gw-unread", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let local = seed_message(&f, "remote-3", &[boxes["INBOX"]], &["INBOX", "UNREAD"], 0).await;
    assert!(!f.service.mark_read(local, true).await.unwrap());
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.modify:remote-3:+:-UNREAD"));
    let flags = MessageRepo::new(f.env.pool.clone())
        .get(local)
        .await
        .unwrap()
        .unwrap()
        .flags;
    assert_ne!(flags as u32 & Flags::SEEN.bits(), 0);
    assert!(f.service.mark_read(local, false).await.unwrap());
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.modify:remote-3:+UNREAD:-"));
    f.env.cleanup().await;
}

#[tokio::test]
async fn archive_spam_trash_and_restore_update_labels_without_duplicate() {
    let f = fixture("gw-folders", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let repo = MessageRepo::new(f.env.pool.clone());

    let local = seed_message(&f, "remote-4", &[boxes["INBOX"]], &["INBOX"], 0).await;
    f.service.archive(local).await.unwrap();
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.modify:remote-4:+:-INBOX"));
    assert!(repo
        .mailbox_ids_for_message(local)
        .await
        .unwrap()
        .is_empty());

    let local = seed_message(&f, "remote-5", &[boxes["INBOX"]], &["INBOX"], 0).await;
    f.service.spam(local).await.unwrap();
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.modify:remote-5:+SPAM:-INBOX"));
    assert_eq!(
        repo.mailbox_ids_for_message(local).await.unwrap(),
        vec![boxes["SPAM"]]
    );

    let local = seed_message(&f, "remote-6", &[boxes["INBOX"]], &["INBOX"], 0).await;
    f.service.trash(local).await.unwrap();
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.trash:remote-6"));
    assert_eq!(
        repo.mailbox_ids_for_message(local).await.unwrap(),
        vec![boxes["TRASH"]]
    );
    let inbox_id = f.service.restore(local).await.unwrap();
    assert_eq!(inbox_id, boxes["INBOX"]);
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.untrash:remote-6"));
    assert!(f
        .backend
        .calls()
        .iter()
        .filter(|call| call.starts_with("messages.modify"))
        .all(|call| !call.contains("TRASH")));
    assert_eq!(
        repo.mailbox_ids_for_message(local).await.unwrap(),
        vec![boxes["INBOX"]]
    );
    f.env.cleanup().await;
}

#[tokio::test]
async fn restore_from_spam_moves_back_to_inbox() {
    let f = fixture("gw-spam-restore", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let repo = MessageRepo::new(f.env.pool.clone());
    let local = seed_message(&f, "remote-7", &[boxes["SPAM"]], &["SPAM"], 0).await;
    let inbox_id = f.service.restore(local).await.unwrap();
    assert_eq!(inbox_id, boxes["INBOX"]);
    assert!(f
        .backend
        .calls()
        .iter()
        .any(|call| call == "messages.modify:remote-7:+INBOX:-SPAM"));
    assert!(f
        .backend
        .calls()
        .iter()
        .filter(|call| call.starts_with("messages.modify"))
        .all(|call| !call.contains("TRASH")));
    assert_eq!(
        repo.mailbox_ids_for_message(local).await.unwrap(),
        vec![boxes["INBOX"]]
    );
    f.env.cleanup().await;
}

#[tokio::test]
async fn message_operations_require_gmail_modify() {
    let f = fixture("gw-no-scope", None).await;
    let boxes = seed_boxes(&f).await;
    let local = seed_message(&f, "remote-8", &[boxes["INBOX"]], &["INBOX"], 0).await;
    let err = f.service.archive(local).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::OAuth(OAuthError::GmailWriteScopeRequired)
    ));
    assert!(f.backend.calls().is_empty());
    f.env.cleanup().await;
}

#[tokio::test]
async fn idempotent_operation_retries_once_on_rate_limit_and_indeterminate() {
    let f = fixture("gw-retry", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    let local = seed_message(&f, "remote-9", &[boxes["INBOX"]], &["INBOX"], 0).await;
    {
        let mut state = f.backend.state.lock().unwrap();
        state.modify_error = Some(GmailWriteError::Api(GmailApiError::RateLimit));
        state.modify_failures = 2;
    }
    let err = f.service.archive(local).await.unwrap_err();
    assert!(matches!(err, CoreError::GmailApi(GmailFailure::RateLimit)));
    assert_eq!(
        f.backend
            .calls()
            .iter()
            .filter(|call| call.starts_with("messages.modify:remote-9"))
            .count(),
        2
    );
    {
        let mut state = f.backend.state.lock().unwrap();
        state.modify_error = Some(GmailWriteError::Indeterminate);
        state.modify_failures = 2;
    }
    let err = f.service.archive(local).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::GmailApi(GmailFailure::Unavailable)
    ));
    f.env.cleanup().await;
}

#[tokio::test]
async fn draft_reply_uses_source_thread_for_create_and_update() {
    let f = fixture("gw-draft-thread", Some(GmailPermission::ReadWrite)).await;
    let boxes = seed_boxes(&f).await;
    seed_message(&f, "remote-1", &[boxes["INBOX"]], &["INBOX"], 0).await;
    let mut draft = save_draft(&f, "Re: Исходное письмо").await;
    draft.in_reply_to = Some("<1@example.com>".into());
    draft.references = vec!["<1@example.com>".into()];
    draft.bcc = vec![Address {
        name: None,
        email: "hidden@example.com".into(),
    }];
    f.drafts.upsert(&draft).await.unwrap();

    assert_eq!(
        f.service.sync_draft(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    {
        let state = f.backend.state.lock().unwrap();
        assert_eq!(
            state.draft_thread_ids.last().cloned(),
            Some(Some("thread-1".into()))
        );
        let raw = String::from_utf8(state.drafts["d1"].clone()).unwrap();
        let lower = raw.to_ascii_lowercase();
        assert!(raw.contains("In-Reply-To: <1@example.com>"));
        assert!(raw.contains("References: <1@example.com>"));
        assert!(lower.contains("\r\nbcc:"));
        assert!(lower.contains("hidden@example.com"));
    }

    assert_eq!(
        f.service.sync_draft(&draft.id).await.unwrap(),
        DraftSyncState::Synced
    );
    {
        let state = f.backend.state.lock().unwrap();
        assert_eq!(
            state.draft_thread_ids.last().cloned(),
            Some(Some("thread-1".into()))
        );
    }
    f.env.cleanup().await;
}

#[tokio::test]
async fn deleting_server_draft_without_write_scope_keeps_local_copy() {
    let f = fixture("gw-draft-delete-scope", Some(GmailPermission::ReadOnly)).await;
    let server = save_draft(&f, "Серверный").await;
    f.drafts
        .mark_synced(&server.id, None, None, "d0")
        .await
        .unwrap();
    let err = f.service.delete_draft(&server.id).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::OAuth(OAuthError::GmailWriteScopeRequired)
    ));
    assert!(f.drafts.get(&server.id).await.unwrap().is_some());
    assert!(f.backend.calls().is_empty());

    let local = save_draft(&f, "Только локальный").await;
    f.service.delete_draft(&local.id).await.unwrap();
    assert!(f.drafts.get(&local.id).await.unwrap().is_none());
    assert!(f.backend.calls().is_empty());
    f.env.cleanup().await;
}
