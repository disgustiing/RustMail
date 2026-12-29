//! Запуск и настройки приложения: логирование, каталоги, локальное хранилище.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::https::default_root_store;
use rustmail_core::adapters::sqlite::{AccountRepo, DraftRepo, MailboxRepo, MessageRepo};
use rustmail_core::adapters::{ImapClient, WindowsSecretStore};
use rustmail_core::db;
use rustmail_core::db::SqlitePool;
use rustmail_core::ports::{ImapAppend, ImapFetch, ImapProbe, SecretStore};
use rustmail_core::services::background_sync::{
    BackgroundSyncConfig, BackgroundSyncManager, SyncNotifier,
};
use rustmail_core::services::idle_watcher::{
    ExecutorSyncTrigger, IdleWatcher, IdleWatcherConfig, SqliteIdleAccountSource,
};
use rustmail_core::services::maintenance;
use rustmail_core::services::oauth::flow::OAuthService;
use rustmail_core::services::oauth::google::GoogleOAuth;
use rustmail_core::services::sync::{AccountSyncSummary, SyncService};
use rustmail_core::services::sync_coordinator::SyncCoordinator;
use tauri::{Emitter, Manager};
use tracing_subscriber::EnvFilter;

use crate::commands::link::open_google_oauth_url;
use crate::commands::AccountSynced;
use crate::notifications::build_notifier;
use crate::oauth::{
    BrowserOpener, GoogleLoginController, LoginNotifier, OAuthServiceFactory, GOOGLE_LOGIN_EVENT,
};

/// Состояние приложения: локальное хранилище и адаптеры портов.
#[allow(dead_code)]
#[derive(Clone)]
pub struct StorageState {
    pub pool: SqlitePool,
    pub blobs: BlobStore,
    pub probe: Arc<dyn ImapProbe>,
    pub fetcher: Arc<dyn ImapFetch>,
    pub appender: Arc<dyn ImapAppend>,
    pub secrets: Arc<dyn SecretStore>,
    /// Защита от параллельного запуска синхронизации (ручной и фоновой).
    pub sync: Arc<SyncCoordinator>,
    /// Менеджер фоновой синхронизации (один на приложение).
    pub background_sync: Arc<BackgroundSyncManager>,
    /// Наблюдение IMAP IDLE (один на приложение).
    pub idle_watcher: Arc<IdleWatcher>,
    /// Одна активная попытка входа Google OAuth.
    pub oauth: Arc<GoogleLoginController<GoogleOAuth>>,
    /// Gmail REST API: синхронизация и обновление меток.
    pub gmail: Arc<dyn crate::gmail::GmailActions>,
    pub sync_router: Arc<crate::sync_router::AppSyncRouter>,
}

/// Логи пишутся в stderr; уровень задаётся переменной `RUST_LOG`.
pub fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,rustmail_app=debug,rustmail_core=debug"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

const SMTP_TEST_SECRET_PREFIX: &str = "rustmail:smtp-test-stage32:";
const DRAFT_RECOVERY_SECRET_PREFIX: &str = "rustmail:draft-recovery-v1:";

pub fn diagnostic_profile_enabled() -> bool {
    option_env!("RUSTMAIL_SMTP_TEST_PROFILE_DIR").is_some()
        || option_env!("RUSTMAIL_DRAFT_RECOVERY_PROFILE_DIR").is_some()
}

pub fn smtp_test_profile_dir() -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    if let Some(raw) = option_env!("RUSTMAIL_DRAFT_RECOVERY_PROFILE_DIR") {
        let path = PathBuf::from(raw);
        if !path.is_absolute()
            || !path.ends_with(
                Path::new("target")
                    .join("stage-draft-recovery")
                    .join("profile"),
            )
        {
            return Err("некорректный путь диагностического профиля черновиков".into());
        }
        return Ok(Some(path));
    }
    let Some(raw) = option_env!("RUSTMAIL_SMTP_TEST_PROFILE_DIR") else {
        return Ok(None);
    };
    let path = PathBuf::from(raw);
    let expected_suffix = Path::new("target")
        .join("stage32")
        .join("smtp-test")
        .join("profile");
    if !path.is_absolute() || !path.ends_with(expected_suffix) {
        return Err("некорректный путь диагностического SMTP-профиля".into());
    }
    Ok(Some(path))
}

struct PrefixedSecretStore {
    inner: Arc<dyn SecretStore>,
    prefix: &'static str,
}

impl PrefixedSecretStore {
    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

impl SecretStore for PrefixedSecretStore {
    fn set(&self, key: &str, secret: &str) -> rustmail_core::error::CoreResult<()> {
        self.inner.set(&self.key(key), secret)
    }

    fn get(&self, key: &str) -> rustmail_core::error::CoreResult<Option<String>> {
        self.inner.get(&self.key(key))
    }

    fn delete(&self, key: &str) -> rustmail_core::error::CoreResult<()> {
        self.inner.delete(&self.key(key))
    }
}

pub fn on_setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = match smtp_test_profile_dir()? {
        Some(path) => path,
        None => app.path().app_data_dir()?,
    };

    // База открывается и мигрирует до показа основного интерфейса. Ошибка
    // миграции возвращается из setup: приложение завершается, а не работает
    // с некорректной схемой.
    let db_path = data_dir.join("rustmail.db");
    let pool = tauri::async_runtime::block_on(db::open_and_migrate(&db_path))?;
    tauri::async_runtime::block_on(pool.mark_interrupted())?;
    let blobs = BlobStore::open(&data_dir)?;

    // GC и восстановление — в фоновой задаче Tokio, не в UI-потоке.
    let gc_pool = pool.clone();
    let gc_blobs = blobs.clone();
    tauri::async_runtime::spawn(async move {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_secs() as i64)
            .unwrap_or(0);
        match maintenance::recover_storage(&gc_pool, &gc_blobs, now).await {
            Ok(report) => tracing::info!(?report, "обслуживание хранилища завершено"),
            Err(err) => tracing::warn!(error = %err, "ошибка обслуживания хранилища"),
        }
    });

    let probe: Arc<dyn ImapProbe> = Arc::new(ImapClient::new());
    let fetcher: Arc<dyn ImapFetch> = Arc::new(ImapClient::new());
    let appender: Arc<dyn ImapAppend> = Arc::new(ImapClient::new());
    let system_secrets: Arc<dyn SecretStore> = Arc::new(WindowsSecretStore::new());
    let secrets: Arc<dyn SecretStore> = if diagnostic_profile_enabled() {
        Arc::new(PrefixedSecretStore {
            inner: system_secrets,
            prefix: if option_env!("RUSTMAIL_DRAFT_RECOVERY_PROFILE_DIR").is_some() {
                DRAFT_RECOVERY_SECRET_PREFIX
            } else {
                SMTP_TEST_SECRET_PREFIX
            },
        })
    } else {
        system_secrets
    };

    let sync = Arc::new(SyncCoordinator::new());
    let accounts = AccountRepo::new(pool.clone());
    let mailboxes = MailboxRepo::new(pool.clone());

    // Повторяем отложенное удаление OAuth-секретов, если прошлый запуск не
    // смог удалить его из Credential Manager после удаления аккаунта.
    let retry_accounts = rustmail_core::services::accounts::AccountService::new(
        probe.clone(),
        secrets.clone(),
        accounts.clone(),
        mailboxes.clone(),
    );
    tauri::async_runtime::spawn(async move {
        match retry_accounts.retry_pending_secret_deletions().await {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "удалены отложенные OAuth-секреты"),
            Err(err) => tracing::warn!(error = %err, "ошибка очистки OAuth-секретов"),
        }
    });
    let mail_notifier = build_notifier(app.handle().clone(), pool.clone());
    let sync_service = Arc::new(
        SyncService::new(
            probe.clone(),
            fetcher.clone(),
            secrets.clone(),
            blobs.clone(),
            accounts.clone(),
            mailboxes.clone(),
            MessageRepo::new(pool.clone()),
        )
        .with_notifications(mail_notifier),
    );
    let app_handle = app.handle().clone();
    let notifier: SyncNotifier = Arc::new(move |summary: &AccountSyncSummary| {
        let payload = AccountSynced {
            account_id: summary.account_id.clone(),
        };
        if let Err(err) = app_handle.emit("account-synced", payload) {
            tracing::warn!(error = %err, "не удалось отправить событие обновления аккаунта");
        }
    });
    let gmail: Arc<dyn crate::gmail::GmailActions> = Arc::new(crate::gmail::AppGmail::new(
        AccountRepo::new(pool.clone()),
        MailboxRepo::new(pool.clone()),
        MessageRepo::new(pool.clone()),
        std::sync::Arc::new(pool.clone()),
        blobs.clone(),
        secrets.clone(),
    ));
    let sync_router = Arc::new(crate::sync_router::AppSyncRouter::new(
        AccountRepo::new(pool.clone()),
        sync_service.clone(),
        gmail.clone(),
    ));
    let background_sync = Arc::new(BackgroundSyncManager::new(
        Arc::new(accounts.clone()),
        sync_router.clone(),
        sync.clone(),
        BackgroundSyncConfig::default(),
        Some(Arc::clone(&notifier)),
    ));

    let imap_idle: Arc<dyn rustmail_core::ports::ImapIdle> = Arc::new(ImapClient::new());
    let idle_source = Arc::new(SqliteIdleAccountSource::new(
        accounts,
        mailboxes,
        secrets.clone(),
    ));
    let idle_trigger = Arc::new(ExecutorSyncTrigger {
        executor: sync_router.clone(),
        coordinator: sync.clone(),
        busy_wait: std::time::Duration::from_secs(2),
        max_wait: rustmail_core::services::idle_watcher::DEFAULT_MAX_SYNC_WAIT,
        notifier: Some(notifier),
    });
    let idle_watcher = Arc::new(IdleWatcher::new(
        imap_idle,
        idle_source,
        idle_trigger,
        IdleWatcherConfig::default(),
    ));

    // Google OAuth: Client ID и Client Secret встроены при сборке
    // (RUSTMAIL_GOOGLE_CLIENT_ID / RUSTMAIL_GOOGLE_CLIENT_SECRET); без них
    // фабрика возвращает oauth_not_configured до открытия браузера.
    let oauth_accounts = AccountRepo::new(pool.clone());
    let oauth_secrets = secrets.clone();
    let oauth_factory: OAuthServiceFactory<GoogleOAuth> = Arc::new(move || {
        let backend = Arc::new(GoogleOAuth::new(default_root_store())?);
        Ok(OAuthService::new(
            backend,
            oauth_accounts.clone(),
            oauth_secrets.clone(),
        ))
    });
    let opener: BrowserOpener =
        Arc::new(|url: &str| open_google_oauth_url(url).map_err(|err| err.code.to_string()));
    let login_handle = app.handle().clone();
    let gmail_for_login = gmail.clone();
    let notifier: LoginNotifier = Arc::new(move |event| {
        if event.status == "connected" {
            if let Some(account_id) = event.account_id.as_deref() {
                gmail_for_login.clear_cached_access(account_id);
            }
        }
        if let Err(err) = login_handle.emit(GOOGLE_LOGIN_EVENT, &event) {
            tracing::warn!(error = %err, "не удалось отправить событие Google OAuth");
        }
    });
    let oauth = Arc::new(GoogleLoginController::new(oauth_factory, opener, notifier));
    app.manage(StorageState {
        pool,
        blobs,
        probe,
        fetcher,
        appender,
        secrets,
        sync,
        background_sync: background_sync.clone(),
        idle_watcher: idle_watcher.clone(),
        oauth,
        gmail,
        sync_router,
    });

    // Фоновый цикл — в задаче Tokio; повторный запуск исключён `try_start`.
    if background_sync.try_start() {
        tauri::async_runtime::spawn(Arc::clone(&background_sync).run());
    }
    if idle_watcher.try_start() {
        tauri::async_runtime::spawn(Arc::clone(&idle_watcher).run());
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        core_version = rustmail_core::VERSION,
        data_dir = %data_dir.display(),
        "RustMail запущен"
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustmail_core::adapters::secrets::MemorySecretStore;

    #[test]
    fn smtp_test_secrets_cannot_read_or_replace_regular_credentials() {
        let system: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
        let key = "rustmail:test-account";
        system.set(key, "regular-value").unwrap();
        let diagnostic = PrefixedSecretStore {
            inner: system.clone(),
            prefix: SMTP_TEST_SECRET_PREFIX,
        };

        assert_eq!(diagnostic.get(key).unwrap(), None);
        diagnostic.set(key, "diagnostic-value").unwrap();
        assert_eq!(
            diagnostic.get(key).unwrap().as_deref(),
            Some("diagnostic-value")
        );
        assert_eq!(system.get(key).unwrap().as_deref(), Some("regular-value"));
        diagnostic.delete(key).unwrap();
        assert_eq!(diagnostic.get(key).unwrap(), None);
        assert_eq!(system.get(key).unwrap().as_deref(), Some("regular-value"));
    }
}
