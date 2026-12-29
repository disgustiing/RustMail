//! Маршрутизация синхронизации для ручных команд и фонового менеджера.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRecord};
use rustmail_core::domain::account::GmailPermission;
use rustmail_core::error::{CoreError, CoreResult, OAuthError};
use rustmail_core::services::background_sync::BackgroundSyncExecutor;
use rustmail_core::services::gmail::{GmailFolderSyncSummary, GmailSyncSummary};
use rustmail_core::services::sync::{AccountSyncSummary, SyncProgress, SyncService, SyncSummary};
use rustmail_core::services::sync_backend::{backend_for, SyncBackend};

use crate::gmail::GmailActions;

pub struct AppSyncRouter {
    accounts: AccountRepo,
    imap: Arc<SyncService>,
    gmail: Arc<dyn GmailActions>,
}

impl AppSyncRouter {
    pub fn new(
        accounts: AccountRepo,
        imap: Arc<SyncService>,
        gmail: Arc<dyn GmailActions>,
    ) -> Self {
        Self {
            accounts,
            imap,
            gmail,
        }
    }

    pub async fn backend(&self, account_id: &str) -> CoreResult<SyncBackend> {
        let started = Instant::now();
        let account = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        let result = backend_for(&account);
        let backend = result.as_ref().map(|b| b.as_str()).unwrap_or("unsupported");
        tracing::info!(
            provider = account.oauth_provider.map(|p| p.as_str()).unwrap_or("none"),
            kind = %account.kind,
            auth_kind = account.auth_kind.as_str(),
            backend,
            stage = "route",
            duration_ms = started.elapsed().as_millis() as u64,
            "выбран backend синхронизации"
        );
        result
    }

    async fn ensure_gmail_permission(&self, account_id: &str) -> CoreResult<()> {
        if self.accounts.gmail_permission(account_id).await? == GmailPermission::Unknown {
            return Err(CoreError::OAuth(OAuthError::GmailScopeRequired));
        }
        Ok(())
    }

    pub async fn sync_gmail(&self, account_id: &str) -> CoreResult<GmailSyncSummary> {
        if self.backend(account_id).await? != SyncBackend::GmailRest {
            return Err(CoreError::Unsupported("аккаунт не использует Gmail REST"));
        }
        self.ensure_gmail_permission(account_id).await?;
        self.gmail.sync_account(account_id).await
    }

    pub async fn sync_account(&self, account_id: &str) -> CoreResult<AccountSyncSummary> {
        match self.backend(account_id).await? {
            SyncBackend::Imap => self.imap.sync_account_notifying(account_id, |_| {}).await,
            SyncBackend::GmailRest => {
                self.ensure_gmail_permission(account_id).await?;
                let summary = self.gmail.sync_account(account_id).await?;
                Ok(gmail_as_account_summary(summary))
            }
        }
    }

    pub async fn sync_account_with_progress(
        &self,
        account_id: &str,
        on_progress: impl FnMut(SyncProgress),
    ) -> CoreResult<AccountSyncSummary> {
        match self.backend(account_id).await? {
            SyncBackend::Imap => self.imap.sync_account(account_id, on_progress).await,
            SyncBackend::GmailRest => {
                self.ensure_gmail_permission(account_id).await?;
                let summary = self.gmail.sync_account(account_id).await?;
                Ok(gmail_as_account_summary(summary))
            }
        }
    }

    pub async fn sync_mailbox(&self, account_id: &str, mailbox_id: i64) -> CoreResult<SyncSummary> {
        match self.backend(account_id).await? {
            SyncBackend::Imap => self.imap.sync_mailbox(account_id, mailbox_id).await,
            SyncBackend::GmailRest => {
                self.ensure_gmail_permission(account_id).await?;
                let summary = self.gmail.sync_mailbox(account_id, mailbox_id).await?;
                Ok(gmail_as_mailbox_summary(summary))
            }
        }
    }

    pub async fn refresh_labels(&self, account_id: &str) -> CoreResult<Vec<MailboxRecord>> {
        match self.backend(account_id).await? {
            SyncBackend::GmailRest => {
                self.ensure_gmail_permission(account_id).await?;
                self.gmail.refresh_labels(account_id).await
            }
            SyncBackend::Imap => Err(CoreError::Unsupported(
                "метки Gmail недоступны для IMAP-аккаунта",
            )),
        }
    }
}

fn gmail_as_mailbox_summary(summary: GmailFolderSyncSummary) -> SyncSummary {
    SyncSummary {
        mailbox_id: summary.mailbox_id,
        fetched: summary.fetched,
        stored: summary.added + summary.updated + summary.removed,
        duplicates: 0,
        deleted: summary.removed,
        skipped_malformed: 0,
        failed: 0,
        failures: Vec::new(),
        new_inbox_keys: Vec::new(),
        uid_validity: 0,
        uid_next: 0,
        flags_updated: summary.flags_updated,
        total_count: summary.total_count,
        unread_count: summary.unread_count,
    }
}

fn gmail_as_account_summary(summary: GmailSyncSummary) -> AccountSyncSummary {
    AccountSyncSummary {
        account_id: summary.account_id,
        folders_total: summary.labels,
        folders_succeeded: summary.labels,
        folders_failed: 0,
        fetched: summary.added + summary.updated,
        stored: summary.added + summary.updated + summary.deleted,
        failed_messages: 0,
        results: Vec::new(),
    }
}

#[async_trait]
impl BackgroundSyncExecutor for AppSyncRouter {
    async fn run_account_sync(&self, account_id: &str) -> CoreResult<AccountSyncSummary> {
        self.sync_account(account_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustmail_core::adapters::files::BlobStore;
    use rustmail_core::adapters::secrets::MemorySecretStore;
    use rustmail_core::adapters::sqlite::{AccountRecord, MailboxRecord, MailboxRepo, MessageRepo};
    use rustmail_core::adapters::ImapClient;
    use rustmail_core::db::open_and_migrate;
    use rustmail_core::domain::account::{AuthKind, OAuthProvider, OAuthStatus};

    struct FakeGmail;

    #[async_trait]
    impl GmailActions for FakeGmail {
        async fn sync_account(&self, account_id: &str) -> CoreResult<GmailSyncSummary> {
            Ok(GmailSyncSummary {
                account_id: account_id.into(),
                mode: "full".into(),
                labels: 2,
                added: 1,
                updated: 0,
                deleted: 0,
                history_id: "42".into(),
            })
        }
        async fn refresh_labels(&self, _account_id: &str) -> CoreResult<Vec<MailboxRecord>> {
            Ok(Vec::new())
        }
        fn clear_cached_access(&self, _account_id: &str) {}
        async fn send_message(
            &self,
            _input: &rustmail_core::services::mail_send::OutgoingInput,
        ) -> CoreResult<rustmail_core::services::mail_send::SendReport> {
            Err(CoreError::Unsupported("Gmail write в тестовом роутере"))
        }
        async fn sync_draft(
            &self,
            _draft_id: &str,
        ) -> CoreResult<rustmail_core::services::drafts::DraftSyncState> {
            Err(CoreError::Unsupported("Gmail write в тестовом роутере"))
        }
        async fn delete_draft(&self, _draft_id: &str) -> CoreResult<()> {
            Err(CoreError::Unsupported("Gmail write в тестовом роутере"))
        }
        async fn sync_mailbox(
            &self,
            _account_id: &str,
            mailbox_id: i64,
        ) -> CoreResult<GmailFolderSyncSummary> {
            Ok(GmailFolderSyncSummary {
                mailbox_id,
                fetched: 2,
                added: 1,
                updated: 0,
                removed: 0,
                flags_updated: 0,
                total_count: 2,
                unread_count: 1,
            })
        }
    }

    #[tokio::test]
    async fn background_executor_uses_gmail_backend_for_saved_google_account() {
        let path = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!(
                "rustmail-router-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path).unwrap();
        let pool = open_and_migrate(&path.join("router.db")).await.unwrap();
        let accounts = AccountRepo::new(pool.clone());
        accounts
            .create(&AccountRecord {
                id: "gmail-router".into(),
                email: "test@example.com".into(),
                display_name: None,
                kind: "gmail".into(),
                auth_kind: AuthKind::Oauth2,
                username: "test@example.com".into(),
                secret_ref: String::new(),
                imap_host: None,
                imap_port: None,
                imap_security: None,
                smtp_host: None,
                smtp_port: None,
                smtp_security: None,
                smtp_username: None,
                smtp_secret_ref: None,
                smtp_auth: None,
                gmail_history_id: None,
                gmail_history_synced_at: None,
                gmail_full_sync_at: None,
                server_saves_sent: None,
                sync_interval_s: 900,
                is_enabled: true,
                created_at: 1,
                updated_at: 1,
                oauth_provider: Some(OAuthProvider::Google),
                oauth_subject: Some("sub-router".into()),
                oauth_secret_ref: Some("rustmail-oauth:gmail-router:v1".into()),
                oauth_secret_version: Some(1),
                oauth_status: OAuthStatus::Active,
            })
            .await
            .unwrap();
        accounts
            .set_gmail_permission("gmail-router", GmailPermission::ReadOnly)
            .await
            .unwrap();
        let imap = Arc::new(SyncService::new(
            Arc::new(ImapClient::new()),
            Arc::new(ImapClient::new()),
            Arc::new(MemorySecretStore::new()),
            BlobStore::open(path.join("blobs")).unwrap(),
            accounts.clone(),
            MailboxRepo::new(pool.clone()),
            MessageRepo::new(pool.clone()),
        ));
        let router = AppSyncRouter::new(accounts, imap, Arc::new(FakeGmail));
        let summary = router.run_account_sync("gmail-router").await.unwrap();
        assert_eq!(summary.folders_total, 2);
        assert_eq!(summary.stored, 1);
        let manual = router
            .sync_account_with_progress("gmail-router", |_| {})
            .await
            .unwrap();
        assert_eq!(manual.stored, 1);
        let folder = router.sync_mailbox("gmail-router", 42).await.unwrap();
        assert_eq!(folder.mailbox_id, 42);
        assert_eq!(folder.unread_count, 1);
        assert!(router.refresh_labels("gmail-router").await.is_ok());
        pool.close().await;
        let _ = std::fs::remove_dir_all(path);
    }

    #[tokio::test]
    async fn gmail_sync_without_confirmed_permission_is_rejected_before_backend_call() {
        let path = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!(
                "rustmail-router-noscope-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path).unwrap();
        let pool = open_and_migrate(&path.join("router.db")).await.unwrap();
        let accounts = AccountRepo::new(pool.clone());
        accounts
            .create(&AccountRecord {
                id: "gmail-no-scope".into(),
                email: "noscope@example.com".into(),
                display_name: None,
                kind: "gmail".into(),
                auth_kind: AuthKind::Oauth2,
                username: "noscope@example.com".into(),
                secret_ref: String::new(),
                imap_host: None,
                imap_port: None,
                imap_security: None,
                smtp_host: None,
                smtp_port: None,
                smtp_security: None,
                smtp_username: None,
                smtp_secret_ref: None,
                smtp_auth: None,
                gmail_history_id: None,
                gmail_history_synced_at: None,
                gmail_full_sync_at: None,
                server_saves_sent: None,
                sync_interval_s: 900,
                is_enabled: true,
                created_at: 1,
                updated_at: 1,
                oauth_provider: Some(OAuthProvider::Google),
                oauth_subject: Some("sub-no-scope".into()),
                oauth_secret_ref: Some("rustmail-oauth:gmail-no-scope:v1".into()),
                oauth_secret_version: Some(1),
                oauth_status: OAuthStatus::Active,
            })
            .await
            .unwrap();
        let imap = Arc::new(SyncService::new(
            Arc::new(ImapClient::new()),
            Arc::new(ImapClient::new()),
            Arc::new(MemorySecretStore::new()),
            BlobStore::open(path.join("blobs")).unwrap(),
            accounts.clone(),
            MailboxRepo::new(pool.clone()),
            MessageRepo::new(pool.clone()),
        ));
        let router = AppSyncRouter::new(accounts, imap, Arc::new(FakeGmail));
        assert!(matches!(
            router.backend("gmail-no-scope").await,
            Ok(SyncBackend::GmailRest)
        ));
        let scope_required = |result: CoreResult<()>| match result {
            Err(CoreError::OAuth(OAuthError::GmailScopeRequired)) => (),
            other => panic!("ожидался GmailScopeRequired, получено: {other:?}"),
        };
        scope_required(router.sync_gmail("gmail-no-scope").await.map(|_| ()));
        scope_required(router.sync_account("gmail-no-scope").await.map(|_| ()));
        scope_required(
            router
                .sync_account_with_progress("gmail-no-scope", |_| {})
                .await
                .map(|_| ()),
        );
        scope_required(router.sync_mailbox("gmail-no-scope", 42).await.map(|_| ()));
        scope_required(router.refresh_labels("gmail-no-scope").await.map(|_| ()));
        scope_required(router.run_account_sync("gmail-no-scope").await.map(|_| ()));
        pool.close().await;
        let _ = std::fs::remove_dir_all(path);
    }
}
