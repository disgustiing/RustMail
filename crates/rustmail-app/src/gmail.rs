//! Gmail REST API в приложении: `GmailService` собирается по запросу из
//! текущих репозиториев, compile-time OAuth-конфигурации и `TokenManager`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::https::{default_root_store, RootCertStore};
use rustmail_core::adapters::sqlite::{
    AccountRepo, DraftRepo, MailboxRecord, MailboxRepo, MessageRepo,
};
use rustmail_core::error::{CoreError, CoreResult};
use rustmail_core::ports::SecretStore;
use rustmail_core::services::drafts::DraftSyncState;
use rustmail_core::services::gmail::{
    GmailFolderSyncSummary, GmailHttpBackend, GmailService, GmailSyncSummary, GmailTokens,
};
use rustmail_core::services::gmail_write::GmailWriteService;
use rustmail_core::services::mail_send::{OutgoingInput, SendReport};
use rustmail_core::services::oauth::google::GoogleOAuth;
use rustmail_core::services::oauth::token_manager::TokenManager;
use rustmail_core::services::sync::{BulkResult, RestoreResult};

#[async_trait]
pub trait GmailActions: Send + Sync {
    async fn sync_account(&self, account_id: &str) -> CoreResult<GmailSyncSummary>;
    async fn sync_mailbox(
        &self,
        account_id: &str,
        mailbox_id: i64,
    ) -> CoreResult<GmailFolderSyncSummary>;
    async fn refresh_labels(&self, account_id: &str) -> CoreResult<Vec<MailboxRecord>>;
    /// Отправка через Gmail REST (`messages.send`).
    async fn send_message(&self, input: &OutgoingInput) -> CoreResult<SendReport>;
    /// Создание/обновление серверного черновика Gmail.
    async fn sync_draft(&self, draft_id: &str) -> CoreResult<DraftSyncState>;
    /// Удаление серверного (если есть) и локального черновика.
    async fn delete_draft(&self, draft_id: &str) -> CoreResult<()>;
    /// Прочитано/непрочитано через метку `UNREAD`.
    async fn mark_read(&self, _message_id: i64, _read: bool) -> CoreResult<bool> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    async fn bulk_mark_read(&self, _message_ids: &[i64], _read: bool) -> CoreResult<BulkResult> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    async fn bulk_archive(&self, _message_ids: &[i64]) -> CoreResult<BulkResult> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    async fn bulk_spam(&self, _message_ids: &[i64]) -> CoreResult<BulkResult> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    async fn bulk_trash(&self, _message_ids: &[i64]) -> CoreResult<BulkResult> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    async fn bulk_restore(&self, _message_ids: &[i64]) -> CoreResult<RestoreResult> {
        Err(CoreError::Unsupported(
            "операция Gmail недоступна в этом контексте",
        ))
    }
    fn clear_cached_access(&self, account_id: &str);
}

pub struct AppGmail {
    accounts: AccountRepo,
    mailboxes: MailboxRepo,
    messages: MessageRepo,
    drafts: Arc<dyn DraftRepo>,
    blobs: BlobStore,
    secrets: Arc<dyn SecretStore>,
    roots: RootCertStore,
    tokens: Mutex<Option<Arc<dyn GmailTokens>>>,
}

impl AppGmail {
    pub fn new(
        accounts: AccountRepo,
        mailboxes: MailboxRepo,
        messages: MessageRepo,
        drafts: Arc<dyn DraftRepo>,
        blobs: BlobStore,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            accounts,
            mailboxes,
            messages,
            drafts,
            blobs,
            secrets,
            roots: default_root_store(),
            tokens: Mutex::new(None),
        }
    }

    fn tokens(&self) -> CoreResult<Arc<dyn GmailTokens>> {
        let tokens = {
            let mut cached = self
                .tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(tokens) = cached.as_ref() {
                Arc::clone(tokens)
            } else {
                let started = Instant::now();
                let backend =
                    Arc::new(GoogleOAuth::new(self.roots.clone()).inspect_err(|err| {
                        let error_code = match err {
                            CoreError::OAuth(oauth) => oauth.code(),
                            _ => "oauth_backend_init_failed",
                        };
                        tracing::warn!(
                            backend = "gmail_rest",
                            stage = "oauth_backend_init",
                            error_code,
                            http_request_sent = false,
                            duration_ms = started.elapsed().as_millis() as u64,
                            "не удалось создать Google OAuth backend"
                        );
                    })?);
                let tokens: Arc<dyn GmailTokens> = Arc::new(TokenManager::new(
                    backend,
                    Arc::clone(&self.secrets),
                    self.accounts.clone(),
                ));
                *cached = Some(Arc::clone(&tokens));
                tokens
            }
        };
        Ok(tokens)
    }

    fn service(&self) -> CoreResult<GmailService> {
        let tokens = self.tokens()?;
        Ok(GmailService::new(
            Arc::new(GmailHttpBackend::new(self.roots.clone())),
            tokens,
            self.accounts.clone(),
            self.mailboxes.clone(),
            self.messages.clone(),
            self.blobs.clone(),
        ))
    }

    fn write_service(&self) -> CoreResult<GmailWriteService> {
        let tokens = self.tokens()?;
        Ok(GmailWriteService::new(
            Arc::new(GmailHttpBackend::new(self.roots.clone())),
            tokens,
            self.accounts.clone(),
            Arc::clone(&self.drafts),
            self.blobs.clone(),
            self.messages.clone(),
            self.mailboxes.clone(),
        ))
    }
}

#[async_trait]
impl GmailActions for AppGmail {
    async fn sync_account(&self, account_id: &str) -> CoreResult<GmailSyncSummary> {
        self.service()?.sync_account(account_id).await
    }

    async fn sync_mailbox(
        &self,
        account_id: &str,
        mailbox_id: i64,
    ) -> CoreResult<GmailFolderSyncSummary> {
        self.service()?.sync_mailbox(account_id, mailbox_id).await
    }

    async fn refresh_labels(&self, account_id: &str) -> CoreResult<Vec<MailboxRecord>> {
        self.service()?.refresh_labels(account_id).await
    }

    async fn send_message(&self, input: &OutgoingInput) -> CoreResult<SendReport> {
        self.write_service()?.send(input).await
    }

    async fn sync_draft(&self, draft_id: &str) -> CoreResult<DraftSyncState> {
        self.write_service()?.sync_draft(draft_id).await
    }

    async fn delete_draft(&self, draft_id: &str) -> CoreResult<()> {
        self.write_service()?.delete_draft(draft_id).await
    }

    async fn mark_read(&self, message_id: i64, read: bool) -> CoreResult<bool> {
        self.write_service()?.mark_read(message_id, read).await
    }

    async fn bulk_mark_read(&self, message_ids: &[i64], read: bool) -> CoreResult<BulkResult> {
        self.write_service()?
            .bulk_mark_read(message_ids, read)
            .await
    }

    async fn bulk_archive(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.write_service()?.bulk_archive(message_ids).await
    }

    async fn bulk_spam(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.write_service()?.bulk_spam(message_ids).await
    }

    async fn bulk_trash(&self, message_ids: &[i64]) -> CoreResult<BulkResult> {
        self.write_service()?.bulk_trash(message_ids).await
    }

    async fn bulk_restore(&self, message_ids: &[i64]) -> CoreResult<RestoreResult> {
        self.write_service()?.bulk_restore(message_ids).await
    }

    fn clear_cached_access(&self, account_id: &str) {
        let tokens = self
            .tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(tokens) = tokens {
            tokens.clear_account(account_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustmail_core::adapters::secrets::MemorySecretStore;
    use rustmail_core::db::open_and_migrate;
    use rustmail_core::error::{CoreError, OAuthError};
    use rustmail_core::services::oauth::provider::google_oauth_configured;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CachedTokens(AtomicUsize);

    #[async_trait]
    impl GmailTokens for CachedTokens {
        async fn access_token(&self, _account_id: &str) -> CoreResult<String> {
            Ok("test-only".into())
        }
        fn clear_account(&self, _account_id: &str) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn sync_uses_compiled_oauth_configuration_before_secret_or_network() {
        let path = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!(
                "gmail-config-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path).unwrap();
        let pool = open_and_migrate(&path.join("test.db")).await.unwrap();
        let app = AppGmail::new(
            AccountRepo::new(pool.clone()),
            MailboxRepo::new(pool.clone()),
            MessageRepo::new(pool.clone()),
            Arc::new(pool.clone()),
            BlobStore::open(path.join("blobs")).unwrap(),
            Arc::new(MemorySecretStore::new()),
        );
        let result = app.sync_account("missing-account").await;
        if google_oauth_configured() {
            assert!(matches!(result, Err(CoreError::NotFound(_))));
        } else {
            assert!(matches!(
                result,
                Err(CoreError::OAuth(OAuthError::NotConfigured))
            ));
        }
        let fake = Arc::new(CachedTokens(AtomicUsize::new(0)));
        let cached: Arc<dyn GmailTokens> = fake.clone();
        *app.tokens.lock().unwrap() = Some(cached.clone());
        app.service().unwrap();
        assert!(Arc::ptr_eq(
            app.tokens.lock().unwrap().as_ref().unwrap(),
            &cached
        ));
        app.clear_cached_access("account");
        assert_eq!(fake.0.load(Ordering::SeqCst), 1);
        pool.close().await;
        let _ = std::fs::remove_dir_all(path);
    }
}
