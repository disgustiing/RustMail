//! Запуск и настройки приложения: логирование, каталоги, локальное хранилище.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rustmail_core::adapters::files::BlobStore;
use rustmail_core::adapters::sqlite::{AccountRepo, MailboxRepo, MessageRepo};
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
use rustmail_core::services::sync::{AccountSyncSummary, SyncService};
use rustmail_core::services::sync_coordinator::SyncCoordinator;
use tauri::{Emitter, Manager};
use tracing_subscriber::EnvFilter;

use crate::commands::AccountSynced;
use crate::notifications::build_notifier;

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

pub fn on_setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app.path().app_data_dir()?;

    // База открывается и мигрирует до показа основного интерфейса. Ошибка
    // миграции возвращается из setup: приложение завершается, а не работает
    // с некорректной схемой.
    let db_path = data_dir.join("rustmail.db");
    let pool = tauri::async_runtime::block_on(db::open_and_migrate(&db_path))?;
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
    let secrets: Arc<dyn SecretStore> = Arc::new(WindowsSecretStore::new());

    let sync = Arc::new(SyncCoordinator::new());
    let accounts = AccountRepo::new(pool.clone());
    let mailboxes = MailboxRepo::new(pool.clone());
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
    let background_sync = Arc::new(BackgroundSyncManager::new(
        Arc::new(accounts.clone()),
        sync_service.clone(),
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
        executor: sync_service,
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
