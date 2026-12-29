//! Фоновая периодическая синхронизация аккаунтов (Этап 8.1).
//!
//! Менеджер не зависит от Tauri: список аккаунтов и выполнение синхронизации
//! приходят через трейты, уведомление об изменениях — через колбэк, логирование
//! идёт через `tracing` с обезличенным идентификатором аккаунта. Синхронизация
//! выполняется последовательно (не более одной операции за раз), использует
//! существующий `SyncService` и общую с ручными командами блокировку
//! `SyncCoordinator`. Курсоры и семантика UIDVALIDITY/UIDNEXT/CONDSTORE не
//! затрагиваются: при ошибке курсоры не сбрасываются, а повтор откладывается
//! с нарастающей паузой.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::watch;

use crate::adapters::sqlite::AccountRepo;
use crate::domain::account::GmailPermission;
use crate::error::{CoreError, CoreResult};
use crate::services::sync::{AccountSyncSummary, SyncService};
use crate::services::sync_backend::{backend_for, SyncBackend};
use crate::services::sync_coordinator::{SyncCoordinator, SyncSource};

/// Интервал по умолчанию для аккаунта без индивидуальной настройки.
pub const DEFAULT_SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Нижняя граница интервала: защищает от слишком частых опросов сервера.
pub const MIN_SYNC_INTERVAL: Duration = Duration::from_secs(60);
/// Верхняя граница интервала: даже при ручной настройке опрос не реже раза в 6 часов.
pub const MAX_SYNC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Параметры менеджера. Значения по умолчанию рассчитаны на рабочий клиент;
/// тесты уменьшают длительности, чтобы не ждать минуты.
#[derive(Debug, Clone)]
pub struct BackgroundSyncConfig {
    /// Период проверки расписания (не период синхронизации).
    pub tick: Duration,
    /// Пауза перед первой синхронизацией нового/запущенного аккаунта.
    pub initial_delay: Duration,
    /// Предельное время одной синхронизации аккаунта.
    pub account_timeout: Duration,
    /// Начальная пауза повтора после временной ошибки.
    pub retry_base: Duration,
    /// Максимальная пауза между повторами (и пауза для постоянных ошибок).
    pub retry_max: Duration,
    /// Разброс первой синхронизации аккаунтов после выхода из сна.
    pub resume_stagger: Duration,
    /// Пауза тика, после которой считаем, что система выходила из сна.
    pub wake_gap: Duration,
    pub min_interval: Duration,
    pub max_interval: Duration,
}

impl Default for BackgroundSyncConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(15),
            initial_delay: Duration::from_secs(5),
            account_timeout: Duration::from_secs(10 * 60),
            retry_base: Duration::from_secs(60),
            retry_max: Duration::from_secs(30 * 60),
            resume_stagger: Duration::from_secs(3),
            wake_gap: Duration::from_secs(120),
            min_interval: MIN_SYNC_INTERVAL,
            max_interval: MAX_SYNC_INTERVAL,
        }
    }
}

/// Аккаунт, доступный для фоновой синхронизации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncAccount {
    pub id: String,
    /// Индивидуальный интервал из настроек аккаунта; `None` — интервал по умолчанию.
    pub interval: Option<Duration>,
}

#[async_trait]
pub trait SyncAccountDirectory: Send + Sync {
    /// Возвращает только активные (включённые) аккаунты.
    async fn syncable_accounts(&self) -> CoreResult<Vec<SyncAccount>>;
}

#[async_trait]
impl SyncAccountDirectory for AccountRepo {
    async fn syncable_accounts(&self) -> CoreResult<Vec<SyncAccount>> {
        let records = self.list().await?;
        let mut accounts = Vec::new();
        for record in records.into_iter().filter(|record| record.is_enabled) {
            // Gmail-аккаунт без подтверждённого gmail.readonly не синхронизируем:
            // OIDC-only токен Gmail API отклоняет с 403 insufficient_scope.
            if matches!(backend_for(&record), Ok(SyncBackend::GmailRest))
                && self.gmail_permission(&record.id).await? == GmailPermission::Unknown
            {
                continue;
            }
            accounts.push(SyncAccount {
                id: record.id,
                interval: if record.sync_interval_s > 0 {
                    Some(Duration::from_secs(record.sync_interval_s as u64))
                } else {
                    None
                },
            });
        }
        Ok(accounts)
    }
}

#[async_trait]
pub trait BackgroundSyncExecutor: Send + Sync {
    async fn run_account_sync(&self, account_id: &str) -> CoreResult<AccountSyncSummary>;
}

#[async_trait]
impl BackgroundSyncExecutor for SyncService {
    async fn run_account_sync(&self, account_id: &str) -> CoreResult<AccountSyncSummary> {
        SyncService::sync_account_notifying(self, account_id, |_| {}).await
    }
}

/// Колбэк уведомления об изменениях после успешной фоновой синхронизации.
pub type SyncNotifier = Arc<dyn Fn(&AccountSyncSummary) + Send + Sync>;

struct AccountSchedule {
    interval: Duration,
    next_due: Instant,
    failures: u32,
}

/// Менеджер фоновой синхронизации. Создаётся один раз при запуске приложения;
/// повторный `try_start` возвращает `false`, поэтому второй цикл не появится.
pub struct BackgroundSyncManager {
    directory: Arc<dyn SyncAccountDirectory>,
    executor: Arc<dyn BackgroundSyncExecutor>,
    coordinator: Arc<SyncCoordinator>,
    config: BackgroundSyncConfig,
    notifier: Option<SyncNotifier>,
    schedules: Mutex<HashMap<String, AccountSchedule>>,
    started: AtomicBool,
    shutdown: watch::Sender<bool>,
    finished: watch::Sender<bool>,
    // Держим приёмники живыми, чтобы канал не закрывался до подписки `run`/`wait_finished`.
    _shutdown_rx: watch::Receiver<bool>,
    _finished_rx: watch::Receiver<bool>,
}

impl BackgroundSyncManager {
    pub fn new(
        directory: Arc<dyn SyncAccountDirectory>,
        executor: Arc<dyn BackgroundSyncExecutor>,
        coordinator: Arc<SyncCoordinator>,
        config: BackgroundSyncConfig,
        notifier: Option<SyncNotifier>,
    ) -> Self {
        let (shutdown, shutdown_rx) = watch::channel(false);
        let (finished, finished_rx) = watch::channel(false);
        Self {
            directory,
            executor,
            coordinator,
            config,
            notifier,
            schedules: Mutex::new(HashMap::new()),
            started: AtomicBool::new(false),
            shutdown,
            finished,
            _shutdown_rx: shutdown_rx,
            _finished_rx: finished_rx,
        }
    }

    /// Помечает менеджер запущенным. Возвращает `true` только для первого
    /// вызова: после `true` вызывающий запускает `run()` в Tokio.
    pub fn try_start(&self) -> bool {
        !self.started.swap(true, Ordering::SeqCst)
    }

    pub fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    pub fn is_finished(&self) -> bool {
        *self.finished.borrow()
    }

    /// Сигнал завершения приложения. Не блокирует: цикл остановится на
    /// ближайшей точке ожидания или отменит текущую синхронизацию.
    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    fn is_shutdown(&self) -> bool {
        *self.shutdown.borrow()
    }

    async fn wait_shutdown(&self) {
        let mut rx = self.shutdown.subscribe();
        let _ = rx.wait_for(|requested| *requested).await;
    }

    /// Ожидание остановки цикла (для тестов и корректного выхода).
    pub async fn wait_finished(&self) {
        let mut rx = self.finished.subscribe();
        let _ = rx.wait_for(|finished| *finished).await;
    }

    /// Основной цикл менеджера. Выполняется в фоновой задаче Tokio.
    pub async fn run(self: Arc<Self>) {
        let _finish_guard = FinishGuard {
            tx: self.finished.clone(),
        };
        tracing::info!(
            tick_ms = self.config.tick.as_millis() as u64,
            "фоновая синхронизация запущена"
        );
        loop {
            if self.is_shutdown() {
                break;
            }
            self.tick_once().await;
            if self.is_shutdown() {
                break;
            }
            let before_sleep = std::time::SystemTime::now();
            tokio::select! {
                _ = self.wait_shutdown() => break,
                _ = tokio::time::sleep(self.config.tick) => {}
            }
            let slept = std::time::SystemTime::now()
                .duration_since(before_sleep)
                .unwrap_or_default();
            if slept >= self.config.wake_gap {
                self.on_wake_from_sleep();
            }
        }
        tracing::info!("фоновая синхронизация остановлена");
    }

    async fn tick_once(self: &Arc<Self>) {
        let accounts = match self.directory.syncable_accounts().await {
            Ok(accounts) => accounts,
            Err(err) => {
                tracing::warn!(
                    error_kind = error_kind(&err),
                    "не удалось получить список аккаунтов для фоновой синхронизации"
                );
                return;
            }
        };
        self.reconcile(&accounts);
        loop {
            if self.is_shutdown() {
                break;
            }
            let Some(account_id) = self.take_due_account() else {
                break;
            };
            if !self.sync_account(&account_id).await {
                // Блокировку держит ручная операция: остальные аккаунты тоже
                // подождут следующий тик, без холостого перебора.
                break;
            }
        }
    }

    fn reconcile(&self, accounts: &[SyncAccount]) {
        let now = Instant::now();
        let enabled: HashSet<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
        let mut schedules = self.schedules.lock().unwrap_or_else(|err| err.into_inner());
        let before = schedules.len();
        schedules.retain(|id, _| enabled.contains(id.as_str()));
        if schedules.len() < before {
            tracing::info!(
                removed = before - schedules.len(),
                "аккаунты исключены из фоновой синхронизации"
            );
        }
        for account in accounts {
            let interval = account
                .interval
                .unwrap_or(DEFAULT_SYNC_INTERVAL)
                .clamp(self.config.min_interval, self.config.max_interval);
            if let Some(schedule) = schedules.get_mut(&account.id) {
                schedule.interval = interval;
            } else {
                let next_due = now + self.config.initial_delay;
                schedules.insert(
                    account.id.clone(),
                    AccountSchedule {
                        interval,
                        next_due,
                        failures: 0,
                    },
                );
                tracing::info!(
                    account = %anonymize_account(&account.id),
                    interval_s = interval.as_secs(),
                    "аккаунт добавлен в фоновую синхронизацию"
                );
            }
        }
    }

    /// Выбирает аккаунт с наступившим сроком и сразу сдвигает его срок на тик
    /// вперёд, чтобы один и тот же аккаунт не было выбран повторно.
    fn take_due_account(&self) -> Option<String> {
        let now = Instant::now();
        let mut schedules = self.schedules.lock().unwrap_or_else(|err| err.into_inner());
        let account_id = schedules
            .iter()
            .filter(|(_, schedule)| schedule.next_due <= now)
            .min_by(|(left_id, left), (right_id, right)| {
                left.next_due
                    .cmp(&right.next_due)
                    .then_with(|| left_id.cmp(right_id))
            })
            .map(|(id, _)| id.clone())?;
        if let Some(schedule) = schedules.get_mut(&account_id) {
            schedule.next_due = now + self.config.tick;
        }
        Some(account_id)
    }

    /// Синхронизирует один аккаунт. Возвращает `false`, если блокировку уже
    /// держит ручная операция.
    async fn sync_account(self: &Arc<Self>, account_id: &str) -> bool {
        let Some(permit) = self.coordinator.try_acquire(SyncSource::Background) else {
            tracing::debug!(
                account = %anonymize_account(account_id),
                "фоновая синхронизация пропущена: уже выполняется другая операция"
            );
            return false;
        };
        let started = Instant::now();
        tracing::debug!(
            account = %anonymize_account(account_id),
            "фоновая синхронизация аккаунта началась"
        );
        let outcome = tokio::select! {
            _ = self.wait_shutdown() => {
                tracing::debug!(
                    account = %anonymize_account(account_id),
                    duration_ms = started.elapsed().as_millis() as u64,
                    "фоновая синхронизация отменена при завершении приложения"
                );
                return true;
            }
            result = tokio::time::timeout(
                self.config.account_timeout,
                self.executor.run_account_sync(account_id),
            ) => result,
        };
        drop(permit);
        let elapsed = started.elapsed();
        match outcome {
            Ok(Ok(summary)) => self.on_summary(account_id, &summary, elapsed),
            Ok(Err(err)) => self.on_error(account_id, &err, elapsed),
            Err(_) => self.on_timeout(account_id, elapsed),
        }
        true
    }

    fn on_summary(&self, account_id: &str, summary: &AccountSyncSummary, elapsed: Duration) {
        if summary.folders_total > 0 && summary.folders_failed == summary.folders_total {
            // `sync_account` возвращает `Ok`, даже если ни одна папка не
            // синхронизирована (например, пропала сеть). Это временная ошибка.
            let delay = self.schedule_retry(account_id, true);
            tracing::warn!(
                account = %anonymize_account(account_id),
                duration_ms = elapsed.as_millis() as u64,
                stored = summary.stored,
                folders_total = summary.folders_total,
                folders_failed = summary.folders_failed,
                retry_in_ms = delay.as_millis() as u64,
                result = "folders_failed",
                "фоновая синхронизация завершилась без успешных папок"
            );
            return;
        }
        let changed = summary_has_changes(summary);
        self.schedule_success(account_id);
        tracing::info!(
            account = %anonymize_account(account_id),
            duration_ms = elapsed.as_millis() as u64,
            stored = summary.stored,
            fetched = summary.fetched,
            folders_total = summary.folders_total,
            folders_failed = summary.folders_failed,
            changed,
            result = "ok",
            "фоновая синхронизация аккаунта завершена"
        );
        if changed {
            if let Some(notifier) = &self.notifier {
                notifier(summary);
            }
        }
    }

    fn on_error(&self, account_id: &str, err: &CoreError, elapsed: Duration) {
        if matches!(err, CoreError::NotFound(_)) {
            // Аккаунт удалён между тиками: убираем из расписания без повторов.
            self.schedules
                .lock()
                .unwrap_or_else(|lock| lock.into_inner())
                .remove(account_id);
            tracing::info!(
                account = %anonymize_account(account_id),
                duration_ms = elapsed.as_millis() as u64,
                error_kind = error_kind(err),
                "аккаунт больше не найден; исключён из фоновой синхронизации"
            );
            return;
        }
        let retryable = is_retryable(err);
        let delay = self.schedule_retry(account_id, retryable);
        tracing::warn!(
            account = %anonymize_account(account_id),
            duration_ms = elapsed.as_millis() as u64,
            error_kind = error_kind(err),
            error_code = match err {
                CoreError::OAuth(oauth) => oauth.code(),
                CoreError::GmailApi(gmail) => gmail.code(),
                _ => error_kind(err),
            },
            retryable,
            retry_in_ms = delay.as_millis() as u64,
            result = "error",
            "фоновая синхронизация аккаунта завершилась с ошибкой"
        );
    }

    fn on_timeout(&self, account_id: &str, elapsed: Duration) {
        let delay = self.schedule_retry(account_id, true);
        tracing::warn!(
            account = %anonymize_account(account_id),
            duration_ms = elapsed.as_millis() as u64,
            error_kind = "timeout",
            retryable = true,
            retry_in_ms = delay.as_millis() as u64,
            result = "timeout",
            "фоновая синхронизация аккаунта превысила таймаут"
        );
    }

    fn schedule_success(&self, account_id: &str) {
        let now = Instant::now();
        let mut schedules = self.schedules.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(schedule) = schedules.get_mut(account_id) {
            schedule.failures = 0;
            schedule.next_due = now + schedule.interval;
        }
    }

    /// Увеличивает счётчик ошибок и откладывает повтор с нарастающей паузой.
    /// Возвращает назначенную паузу.
    fn schedule_retry(&self, account_id: &str, retryable: bool) -> Duration {
        let now = Instant::now();
        let mut schedules = self.schedules.lock().unwrap_or_else(|err| err.into_inner());
        let Some(schedule) = schedules.get_mut(account_id) else {
            return Duration::ZERO;
        };
        schedule.failures = schedule.failures.saturating_add(1);
        let delay = retry_delay(
            retryable,
            schedule.failures,
            self.config.retry_base,
            self.config.retry_max,
        );
        schedule.next_due = now + delay;
        delay
    }

    /// После сна Windows сдвигаем сроки и разносим запуск аккаунтов, чтобы не
    /// запускать все синхронизации одновременно и не долбить сервер пачкой.
    fn on_wake_from_sleep(&self) {
        let now = Instant::now();
        let mut schedules = self.schedules.lock().unwrap_or_else(|err| err.into_inner());
        let mut ids: Vec<String> = schedules.keys().cloned().collect();
        ids.sort();
        let count = ids.len();
        for (index, id) in ids.into_iter().enumerate() {
            if let Some(schedule) = schedules.get_mut(&id) {
                schedule.failures = 0;
                schedule.next_due = now + self.config.resume_stagger * index as u32;
            }
        }
        tracing::info!(
            accounts = count,
            stagger_ms = self.config.resume_stagger.as_millis() as u64,
            "обнаружено пробуждение после сна; расписание фоновой синхронизации обновлено"
        );
    }
}

struct FinishGuard {
    tx: watch::Sender<bool>,
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.tx.send_replace(true);
    }
}

/// Пауза перед повтором: для временных ошибок растёт экспоненциально от
/// `base` до `max`; для постоянных (неверный пароль и т.п.) сразу равна `max`,
/// чтобы не долбить сервер.
pub(crate) fn retry_delay(
    retryable: bool,
    failures: u32,
    base: Duration,
    max: Duration,
) -> Duration {
    if !retryable {
        return max;
    }
    let exponent = failures.saturating_sub(1).min(10);
    let factor = 1u32 << exponent;
    base.saturating_mul(factor).min(max)
}

/// Можно ли повторить синхронизацию после этой ошибки с обычной паузой.
pub(crate) fn is_retryable(err: &CoreError) -> bool {
    matches!(
        err,
        CoreError::Connection(_)
            | CoreError::Tls(_)
            | CoreError::Protocol(_)
            | CoreError::Database(_)
            | CoreError::Storage(_)
            | CoreError::BlobCorrupted(_)
            | CoreError::BlobUnavailable(_)
            | CoreError::Integrity(_)
            | CoreError::GmailApi(crate::error::GmailFailure::RateLimit)
            | CoreError::GmailApi(crate::error::GmailFailure::Unavailable)
    )
}

/// Короткое имя типа ошибки для логов: без текста ошибки и данных сервера.
pub(crate) fn error_kind(err: &CoreError) -> &'static str {
    match err {
        CoreError::Database(_) => "database",
        CoreError::Migration(_) => "migration",
        CoreError::Storage(_) => "storage",
        CoreError::InvalidSha256(_) => "invalid_sha256",
        CoreError::BlobCorrupted(_) => "blob_corrupted",
        CoreError::BlobUnavailable(_) => "blob_unavailable",
        CoreError::Integrity(_) => "integrity",
        CoreError::Invalid(_) => "invalid",
        CoreError::Unsupported(_) => "unsupported",
        CoreError::NotFound(_) => "not_found",
        CoreError::Secret(_) => "secret",
        CoreError::Connection(_) => "connection",
        CoreError::Tls(_) => "tls",
        CoreError::Authentication(_) => "authentication",
        CoreError::Protocol(_) => "protocol",
        CoreError::OAuth(_) => "oauth",
        CoreError::GmailApi(_) => "gmail_api",
    }
}

pub(crate) fn summary_has_changes(summary: &AccountSyncSummary) -> bool {
    summary.stored > 0
        || summary.fetched > 0
        || summary.results.iter().any(|result| {
            result
                .summary
                .as_ref()
                .is_some_and(|folder| folder.stored > 0 || folder.fetched > 0 || folder.deleted > 0)
        })
}

/// Обезличенный идентификатор аккаунта для логов: UUID/email в лог не попадают.
pub fn anonymize_account(account_id: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    account_id.hash(&mut hasher);
    format!("acct-{:08x}", hasher.finish() as u32)
}

impl SyncAccount {
    /// Удобный конструктор для тестов и вызывающего кода.
    pub fn new(id: impl Into<String>, interval: Option<Duration>) -> Self {
        Self {
            id: id.into(),
            interval,
        }
    }
}
