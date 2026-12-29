//! IMAP IDLE: наблюдение за папками активных аккаунтов (Этап 8.2).
//!
//! Watcher — ускоритель обнаружения изменений поверх этапа 8.1: он не получает
//! и не сохраняет письма, а только ждёт уведомление IDLE и запускает
//! существующую синхронизацию через [`SyncCoordinator`] и общий executor.
//! Периодическая синхронизация остаётся резервным механизмом и не отключается.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{
    IdleCycleOutcome, IdleWatchRequest, ImapCredentials, ImapEndpoint, ImapIdle,
};
use crate::services::background_sync::{
    anonymize_account, error_kind, is_retryable, retry_delay, summary_has_changes, SyncNotifier,
};
use crate::services::sync_coordinator::{SyncCoordinator, SyncSource};

/// Максимальная длительность одного IDLE-ожидания. RFC 2177 рекомендует
/// возобновлять IDLE не реже чем раз в 29 минут; берём запас меньше этого.
pub const MAX_IDLE: Duration = Duration::from_secs(25 * 60);
/// Таймаут чтения сокета внутри IDLE: период проверки отмены и лимита времени.
pub const POLL_TIMEOUT: Duration = Duration::from_secs(15);
/// Начальная пауза перед повторным подключением после обрыва.
pub const RECONNECT_BASE: Duration = Duration::from_secs(5);
/// Верхняя граница паузы переподключения.
pub const RECONNECT_MAX: Duration = Duration::from_secs(10 * 60);
/// Пауза, после которой считаем, что система выходила из сна: backoff сбрасывается.
pub const WAKE_GAP: Duration = Duration::from_secs(120);

/// Параметры watcher'а. Длительности уменьшаются в тестах.
#[derive(Debug, Clone)]
pub struct IdleWatcherConfig {
    /// Период сверки списка аккаунтов с набором задач наблюдения.
    pub tick: Duration,
    pub max_idle: Duration,
    pub poll_timeout: Duration,
    pub reconnect_base: Duration,
    pub reconnect_max: Duration,
    pub wake_gap: Duration,
}

impl Default for IdleWatcherConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            max_idle: MAX_IDLE,
            poll_timeout: POLL_TIMEOUT,
            reconnect_base: RECONNECT_BASE,
            reconnect_max: RECONNECT_MAX,
            wake_gap: WAKE_GAP,
        }
    }
}

/// Цель наблюдения для одного IDLE-цикла.
#[derive(Debug, Clone)]
pub struct IdleTarget {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    /// Удалённое имя отслеживаемой папки (приоритет — INBOX).
    pub mailbox_remote_key: String,
}

/// Поставщик целей IDLE: параметры подключения и список активных аккаунтов.
#[async_trait]
pub trait IdleAccountSource: Send + Sync {
    /// Идентификаторы активных (включённых) аккаунтов.
    async fn idle_account_ids(&self) -> CoreResult<Vec<String>>;
    /// Параметры IDLE-подключения аккаунта. `Ok(None)` — аккаунт удалён или
    /// не может участвовать в IDLE (нет сервера/секретов/папки).
    async fn idle_target(&self, account_id: &str) -> CoreResult<Option<IdleTarget>>;
}

/// Запуск синхронизации после уведомления IDLE. Реализуется тем же executor'ом,
/// что и фоновая синхронизация, — второй механизм не создаётся.
#[async_trait]
pub trait IdleSyncTrigger: Send + Sync {
    async fn run_sync(&self, account_id: &str);
}

/// Триггер на базе `BackgroundSyncExecutor`: запуск с координацией.
pub struct ExecutorSyncTrigger {
    pub executor: Arc<dyn crate::services::background_sync::BackgroundSyncExecutor>,
    pub coordinator: Arc<SyncCoordinator>,
    pub busy_wait: Duration,
    pub max_wait: Duration,
    /// Уведомление об изменениях (то же, что у фоновой синхронизации).
    pub notifier: Option<SyncNotifier>,
}

#[async_trait]
impl IdleSyncTrigger for ExecutorSyncTrigger {
    async fn run_sync(&self, account_id: &str) {
        // Блокировку берём здесь, а не в watcher'е, чтобы `idle_cycle` не
        // держал её во время ожидания уведомления. Если идёт ручная или
        // фоновая синхронизация, ждём её завершения и выполняем один
        // дополнительный проход — не больше, без очереди.
        let deadline = tokio::time::Instant::now() + self.max_wait;
        let permit = loop {
            if let Some(permit) = self.coordinator.try_acquire(SyncSource::Background) {
                break Some(permit);
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::debug!(
                    account = %anonymize_account(account_id),
                    "координатор занят слишком долго; IDLE-уведомление поглощено"
                );
                break None;
            }
            tokio::time::sleep(self.busy_wait).await;
        };
        let Some(permit) = permit else {
            return;
        };
        let result = self.executor.run_account_sync(account_id).await;
        drop(permit);
        match result {
            Ok(summary) => {
                let all_failed =
                    summary.folders_total > 0 && summary.folders_failed == summary.folders_total;
                let changed = !all_failed && summary_has_changes(&summary);
                tracing::info!(
                    account = %anonymize_account(account_id),
                    stored = summary.stored,
                    fetched = summary.fetched,
                    changed,
                    "синхронизация после IDLE-уведомления завершена"
                );
                if changed {
                    if let Some(notifier) = &self.notifier {
                        notifier(&summary);
                    }
                }
            }
            Err(err) => tracing::warn!(
                account = %anonymize_account(account_id),
                error_kind = error_kind(&err),
                "синхронизация после IDLE-уведомления завершилась с ошибкой"
            ),
        }
    }
}

/// Максимальное ожидание освобождения координатора по умолчанию.
pub const DEFAULT_MAX_SYNC_WAIT: Duration = Duration::from_secs(5 * 60);

/// Реальный источник цели IDLE из SQLite, секретов и INBOX-папки аккаунта.
pub struct SqliteIdleAccountSource {
    accounts: crate::adapters::sqlite::AccountRepo,
    mailboxes: crate::adapters::sqlite::MailboxRepo,
    secrets: Arc<dyn crate::ports::SecretStore>,
}

impl SqliteIdleAccountSource {
    pub fn new(
        accounts: crate::adapters::sqlite::AccountRepo,
        mailboxes: crate::adapters::sqlite::MailboxRepo,
        secrets: Arc<dyn crate::ports::SecretStore>,
    ) -> Self {
        Self {
            accounts,
            mailboxes,
            secrets,
        }
    }
}

#[async_trait]
impl IdleAccountSource for SqliteIdleAccountSource {
    async fn idle_account_ids(&self) -> CoreResult<Vec<String>> {
        let accounts = self.accounts.list().await?;
        Ok(accounts
            .into_iter()
            .filter(|account| {
                account.is_enabled
                    && matches!(
                        crate::services::sync_backend::backend_for(account),
                        Ok(crate::services::sync_backend::SyncBackend::Imap)
                    )
            })
            .map(|account| account.id)
            .collect())
    }

    async fn idle_target(&self, account_id: &str) -> CoreResult<Option<IdleTarget>> {
        let Some(account) = self.accounts.get(account_id).await? else {
            return Ok(None);
        };
        if !account.is_enabled {
            return Ok(None);
        }
        let (Some(host), Some(port), Some(security)) = (
            account.imap_host.clone(),
            account.imap_port,
            account.imap_security.as_deref(),
        ) else {
            return Ok(None);
        };
        let Some(port) = u16::try_from(port).ok() else {
            return Ok(None);
        };
        let Some(security) = crate::domain::account::ImapSecurity::parse(security) else {
            return Ok(None);
        };
        let Some(mailbox) = self.mailboxes.find_by_role(account_id, "inbox").await? else {
            return Ok(None);
        };
        let password = match account.auth_kind {
            crate::domain::account::AuthKind::Password => {
                match self.secrets.get(&account.secret_ref)? {
                    Some(password) => password,
                    None => return Ok(None),
                }
            }
            // IDLE для OAuth 2.0 появится вместе с OAuth-потоком.
            crate::domain::account::AuthKind::Oauth2 => return Ok(None),
        };
        Ok(Some(IdleTarget {
            endpoint: ImapEndpoint {
                host,
                port,
                security,
            },
            credentials: ImapCredentials {
                username: account.username,
                password,
            },
            mailbox_remote_key: mailbox.remote_key,
        }))
    }
}

/// Менеджер IDLE-наблюдения. Один экземпляр на приложение (`try_start`);
/// на каждый аккаунт — не более одной последовательной задачи наблюдения.
pub struct IdleWatcher {
    idle: Arc<dyn ImapIdle>,
    targets: Arc<dyn IdleAccountSource>,
    trigger: Arc<dyn IdleSyncTrigger>,
    config: IdleWatcherConfig,
    /// Единый флаг остановки (закрытие приложения).
    shutdown: Arc<AtomicBool>,
    /// Флаги остановки по аккаунтам (удаление/отключение аккаунта).
    account_stops: Arc<std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>>,
    /// Аккаунты, для которых IDLE не запускается до перезапуска приложения:
    /// сервер без IDLE или явная остановка (удаление аккаунта).
    dormant: Arc<std::sync::Mutex<HashSet<String>>>,
    started: AtomicBool,
}

impl IdleWatcher {
    pub fn new(
        idle: Arc<dyn ImapIdle>,
        targets: Arc<dyn IdleAccountSource>,
        trigger: Arc<dyn IdleSyncTrigger>,
        config: IdleWatcherConfig,
    ) -> Self {
        Self {
            idle,
            targets,
            trigger,
            config,
            shutdown: Arc::new(AtomicBool::new(false)),
            account_stops: Arc::new(std::sync::Mutex::new(HashMap::new())),
            dormant: Arc::new(std::sync::Mutex::new(HashSet::new())),
            started: AtomicBool::new(false),
        }
    }

    pub fn try_start(&self) -> bool {
        !self.started.swap(true, Ordering::SeqCst)
    }

    pub fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    /// Остановка всех IDLE-циклов (закрытие приложения).
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// Остановка наблюдения за конкретным аккаунтом (удаление/отключение).
    /// Цикл завершит IDLE на ближайшей проверке флага (до `poll_timeout`).
    pub fn stop_account(&self, account_id: &str) {
        let flag = self
            .account_stops
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(account_id);
        if let Some(flag) = flag {
            flag.store(true, Ordering::SeqCst);
            self.dormant
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .insert(account_id.to_string());
            tracing::info!(
                account = %anonymize_account(account_id),
                "IDLE-наблюдение аккаунта остановлено"
            );
        }
    }

    /// Основной цикл: раз в `tick` сверяет список аккаунтов с задачами
    /// наблюдения и запускает недостающие. Блокирующих операций нет.
    pub async fn run(self: Arc<Self>) {
        tracing::info!("IDLE-наблюдение запущено");
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            match self.targets.idle_account_ids().await {
                Ok(ids) => self.reconcile(&ids),
                Err(err) => tracing::warn!(
                    error_kind = error_kind(&err),
                    "не удалось получить список аккаунтов для IDLE-наблюдения"
                ),
            }
            tokio::select! {
                _ = wait_flag(&self.shutdown) => break,
                _ = tokio::time::sleep(self.config.tick) => {}
            }
        }
        let stops: Vec<Arc<AtomicBool>> = self
            .account_stops
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .cloned()
            .collect();
        for flag in stops {
            flag.store(true, Ordering::SeqCst);
        }
        tracing::info!("IDLE-наблюдение остановлено");
    }

    fn reconcile(&self, ids: &[String]) {
        let enabled: HashSet<&str> = ids.iter().map(|id| id.as_str()).collect();
        let mut stops = self
            .account_stops
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut removed = Vec::new();
        stops.retain(|id, flag| {
            let keep = enabled.contains(id.as_str());
            if !keep {
                removed.push(Arc::clone(flag));
            }
            keep
        });
        let to_start: Vec<String> = {
            let dormant = self.dormant.lock().unwrap_or_else(|err| err.into_inner());
            ids.iter()
                .filter(|id| !stops.contains_key(*id) && !dormant.contains(*id))
                .cloned()
                .collect()
        };
        for id in &to_start {
            stops.insert(id.clone(), Arc::new(AtomicBool::new(false)));
        }
        let flags: Vec<(String, Arc<AtomicBool>)> = to_start
            .iter()
            .filter_map(|id| stops.get(id).map(|flag| (id.clone(), Arc::clone(flag))))
            .collect();
        drop(stops);
        let mut dormant = self.dormant.lock().unwrap_or_else(|err| err.into_inner());
        dormant.retain(|id| enabled.contains(id.as_str()));
        for flag in removed {
            flag.store(true, Ordering::SeqCst);
        }
        for (id, flag) in flags {
            if dormant.contains(&id) {
                continue;
            }
            let watcher = Arc::new(Self {
                idle: Arc::clone(&self.idle),
                targets: Arc::clone(&self.targets),
                trigger: Arc::clone(&self.trigger),
                config: self.config.clone(),
                shutdown: Arc::clone(&self.shutdown),
                account_stops: Arc::clone(&self.account_stops),
                dormant: Arc::clone(&self.dormant),
                started: AtomicBool::new(true),
            });
            tracing::info!(
                account = %anonymize_account(&id),
                "IDLE-наблюдение аккаунта запланировано"
            );
            tokio::spawn(Self::watch_account(watcher, id, flag));
        }
    }

    /// Жизненный цикл одного аккаунта: цикл IDLE -> уведомление -> синхронизация
    /// -> снова IDLE; при ошибке — backoff и переподключение.
    async fn watch_account(watcher: Arc<Self>, account_id: String, stop: Arc<AtomicBool>) {
        let mut failures: u32 = 0;
        let mut last_disconnect: Option<Instant> = None;
        tracing::info!(
            account = %anonymize_account(&account_id),
            "IDLE-наблюдение аккаунта начато"
        );
        loop {
            if watcher.shutdown.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst) {
                break;
            }
            if let Some(at) = last_disconnect {
                if at.elapsed() >= watcher.config.wake_gap {
                    // Вероятный сон Windows: счётчик ошибок устарел, сбрасываем.
                    failures = 0;
                    last_disconnect = None;
                }
            }
            let target = match watcher.targets.idle_target(&account_id).await {
                Ok(Some(target)) => target,
                Ok(None) => {
                    tracing::info!(
                        account = %anonymize_account(&account_id),
                        "аккаунт не готов к IDLE; наблюдение остановлено"
                    );
                    break;
                }
                Err(err) => {
                    failures = failures.saturating_add(1);
                    let delay = watcher.backoff(failures, &err);
                    tracing::warn!(
                        account = %anonymize_account(&account_id),
                        error_kind = error_kind(&err),
                        retry_in_ms = delay.as_millis() as u64,
                        "не удалось получить цель IDLE; переподключение отложено"
                    );
                    if !pause(&watcher.shutdown, &stop, delay).await {
                        break;
                    }
                    continue;
                }
            };
            let request = IdleWatchRequest {
                endpoint: target.endpoint.clone(),
                credentials: target.credentials.clone(),
                mailbox_remote_key: target.mailbox_remote_key.clone(),
                max_idle: watcher.config.max_idle,
                poll_timeout: watcher.config.poll_timeout,
                cancel: Arc::clone(&stop),
            };
            match watcher.idle.idle_cycle(request).await {
                Ok(IdleCycleOutcome::Unsupported) => {
                    watcher
                        .dormant
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .insert(account_id.clone());
                    tracing::warn!(
                        account = %anonymize_account(&account_id),
                        "сервер не поддерживает IDLE; fallback to periodic sync"
                    );
                    break;
                }
                Ok(IdleCycleOutcome::Finished { notified }) => {
                    tracing::info!(
                        account = %anonymize_account(&account_id),
                        notified,
                        "IDLE finished"
                    );
                    if notified {
                        failures = 0;
                        tracing::info!(
                            account = %anonymize_account(&account_id),
                            "IDLE notification received"
                        );
                        watcher.trigger.run_sync(&account_id).await;
                    }
                    // Сразу переходим к следующему циклу IDLE.
                }
                Err(err) => {
                    failures = failures.saturating_add(1);
                    last_disconnect = Some(Instant::now());
                    let delay = watcher.backoff(failures, &err);
                    tracing::warn!(
                        account = %anonymize_account(&account_id),
                        error_kind = error_kind(&err),
                        reconnect_scheduled_in_ms = delay.as_millis() as u64,
                        "IDLE-соединение прервано; reconnect scheduled"
                    );
                    if !pause(&watcher.shutdown, &stop, delay).await {
                        break;
                    }
                }
            }
        }
        watcher
            .account_stops
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&account_id);
        tracing::info!(
            account = %anonymize_account(&account_id),
            "IDLE-наблюдение аккаунта завершено"
        );
    }

    fn backoff(&self, failures: u32, err: &CoreError) -> Duration {
        retry_delay(
            is_retryable(err),
            failures,
            self.config.reconnect_base,
            self.config.reconnect_max,
        )
    }
}

/// Пауза с прерыванием по отмене аккаунта или shutdown. `false` — остановка.
async fn pause(shutdown: &Arc<AtomicBool>, stop: &Arc<AtomicBool>, delay: Duration) -> bool {
    tokio::select! {
        _ = wait_flag(stop) => false,
        _ = wait_flag(shutdown) => false,
        _ = tokio::time::sleep(delay) => true,
    }
}

/// Ожидание установки атомарного флага с опросом; интервал мал, но цикл только
/// для ожидания — CPU не нагружает.
async fn wait_flag(flag: &Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
