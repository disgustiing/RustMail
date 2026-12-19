//! Уведомления о новых входящих письмах (Этап 8.3).
//!
//! Ядро не знает о Tauri и Windows: здесь определяются письма, достойные
//! уведомления, отсекаются повторы и формируется безопасное по приватности
//! событие. Конкретный показ системного уведомления — в `rustmail-app`.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};

/// Сколько ключей уже обработанных писем помнит дедупликатор.
pub const SEEN_CAPACITY: usize = 1024;

/// Окно свежести письма. Более старые письма не вызывают уведомления:
/// это защищает от первичной загрузки, догрузки архива и переноса старых
/// писем в «Входящие».
pub const FRESH_WINDOW_HOURS: i64 = 24;

/// Событие системного уведомления. Содержит только счётчик и аккаунт:
/// тема, отправитель, фрагмент и тело письма сюда не попадают.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMailEvent {
    pub account_id: String,
    pub account_email: String,
    pub new_count: usize,
}

impl NewMailEvent {
    pub fn title(&self) -> &'static str {
        "RustMail"
    }

    /// Текст уведомления. Намеренно не раскрывает содержимое писем.
    pub fn body(&self) -> String {
        if self.new_count == 1 {
            format!("Новое письмо · {}", self.account_email)
        } else {
            format!("Новых писем: {} · {}", self.new_count, self.account_email)
        }
    }
}

/// Кандидат на уведомление: новое письмо, сохранённое в «Входящие».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMailCandidate {
    pub uid: u32,
    pub seen: bool,
    pub sent_at: DateTime<Utc>,
}

/// Отбирает ключи новых писем для уведомления.
///
/// - `incremental == false` (первичная синхронизация папки или смена
///   UIDVALIDITY) — уведомлений нет;
/// - прочитанные письма не уведомляют;
/// - письма старше `FRESH_WINDOW_HOURS` не уведомляют.
pub fn select_notifiable_keys(
    account_id: &str,
    mailbox_id: i64,
    uid_validity: u32,
    incremental: bool,
    candidates: &[NewMailCandidate],
    now: DateTime<Utc>,
) -> Vec<String> {
    if !incremental {
        return Vec::new();
    }
    let cutoff = now - Duration::hours(FRESH_WINDOW_HOURS);
    let mut keys = Vec::new();
    for candidate in candidates {
        if candidate.seen || candidate.sent_at < cutoff {
            continue;
        }
        keys.push(format!(
            "{account_id}:{mailbox_id}:{uid_validity}:{}",
            candidate.uid
        ));
    }
    if !candidates.is_empty() {
        tracing::debug!(
            account_id,
            candidates = candidates.len(),
            selected = keys.len(),
            "фильтр новых писем (прочитанные и старые отсеяны)"
        );
    }
    keys
}

struct SeenKeys {
    set: HashSet<String>,
    order: VecDeque<String>,
}

/// Ограниченный набор ключей уже обработанных писем. Повторный ключ
/// (например, при пересечении фоновой синхронизации и IDLE) отбрасывается.
pub struct NotificationGate {
    seen: Mutex<SeenKeys>,
    capacity: usize,
}

impl NotificationGate {
    pub fn new(capacity: usize) -> Self {
        Self {
            seen: Mutex::new(SeenKeys {
                set: HashSet::new(),
                order: VecDeque::new(),
            }),
            capacity: capacity.max(1),
        }
    }

    /// Возвращает только ещё не встречавшиеся ключи и запоминает их.
    pub fn keep_new(&self, keys: &[String]) -> Vec<String> {
        let mut state = self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut fresh = Vec::new();
        for key in keys {
            if state.set.contains(key) {
                continue;
            }
            while state.set.len() >= self.capacity {
                match state.order.pop_front() {
                    Some(oldest) => {
                        state.set.remove(&oldest);
                    }
                    None => break,
                }
            }
            state.set.insert(key.clone());
            state.order.push_back(key.clone());
            fresh.push(key.clone());
        }
        fresh
    }
}

impl Default for NotificationGate {
    fn default() -> Self {
        Self::new(SEEN_CAPACITY)
    }
}

/// Куда передаётся событие для показа. Реализация не должна блокировать
/// синхронизацию: показ выполняется асинхронно, ошибки не влияют на неё.
#[async_trait]
pub trait NewMailSink: Send + Sync {
    async fn show(&self, event: NewMailEvent) -> Result<(), String>;
}

/// Дедупликация + передача события в `NewMailSink`.
pub struct NewMailNotifier {
    gate: NotificationGate,
    sink: Arc<dyn NewMailSink>,
}

impl NewMailNotifier {
    pub fn new(sink: Arc<dyn NewMailSink>) -> Self {
        Self {
            gate: NotificationGate::default(),
            sink,
        }
    }

    /// Отправляет уведомление, если среди ключей есть новые. Возвращает число
    /// учтённых писем. Ошибка показа логируется и не возвращается вызывающему.
    pub async fn notify_if_new(
        &self,
        account_id: &str,
        account_email: &str,
        keys: &[String],
    ) -> usize {
        let fresh = self.gate.keep_new(keys);
        if fresh.is_empty() {
            tracing::debug!(
                account_id,
                candidates = keys.len(),
                "новые письма отсеяны как уже обработанные"
            );
            return 0;
        }
        tracing::info!(
            account_id,
            candidates = keys.len(),
            passed = fresh.len(),
            "письма прошли фильтр уведомлений"
        );
        let event = NewMailEvent {
            account_id: account_id.to_string(),
            account_email: account_email.to_string(),
            new_count: fresh.len(),
        };
        let count = fresh.len();
        if let Err(err) = self.sink.show(event).await {
            tracing::warn!(error = %err, "не удалось показать уведомление о новых письмах");
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(hours_ago: i64) -> DateTime<Utc> {
        Utc::now() - Duration::hours(hours_ago)
    }

    fn candidate(uid: u32, seen: bool, hours_ago: i64) -> NewMailCandidate {
        NewMailCandidate {
            uid,
            seen,
            sent_at: ts(hours_ago),
        }
    }

    #[test]
    fn initial_or_full_resync_does_not_notify() {
        let keys =
            select_notifiable_keys("acc", 1, 7, false, &[candidate(10, false, 0)], Utc::now());
        assert!(keys.is_empty());
    }

    #[test]
    fn fresh_unread_incremental_message_is_selected() {
        let keys = select_notifiable_keys(
            "acc",
            3,
            7,
            true,
            &[
                candidate(10, false, 0),
                candidate(11, true, 0),
                candidate(12, false, 48),
            ],
            Utc::now(),
        );
        assert_eq!(keys, vec!["acc:3:7:10".to_string()]);
    }

    #[test]
    fn keys_are_scoped_by_account_mailbox_and_uidvalidity() {
        let now = Utc::now();
        let a = select_notifiable_keys("acc-a", 1, 7, true, &[candidate(10, false, 0)], now);
        let b = select_notifiable_keys("acc-b", 1, 7, true, &[candidate(10, false, 0)], now);
        let c = select_notifiable_keys("acc-a", 1, 8, true, &[candidate(10, false, 0)], now);
        assert_ne!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn gate_drops_duplicate_keys_and_is_bounded() {
        let gate = NotificationGate::new(2);
        assert_eq!(gate.keep_new(&["a".into(), "b".into()]), vec!["a", "b"]);
        assert!(gate.keep_new(&["a".into(), "b".into()]).is_empty());
        assert_eq!(gate.keep_new(&["c".into()]), vec!["c"]);
        // Самая старая запись вытеснена, но недавние помнятся.
        assert!(gate.keep_new(&["b".into(), "c".into()]).is_empty());
    }

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<NewMailEvent>>,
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

    #[tokio::test]
    async fn notifier_does_not_repeat_the_same_message() {
        let sink = Arc::new(RecordingSink::default());
        let notifier = NewMailNotifier::new(sink.clone());
        let keys = vec!["acc:1:7:10".to_string()];

        assert_eq!(
            notifier
                .notify_if_new("acc", "user@example.com", &keys)
                .await,
            1
        );
        // Пересечение фоновой синхронизации и IDLE: тот же ключ не уведомляет.
        assert_eq!(
            notifier
                .notify_if_new("acc", "user@example.com", &keys)
                .await,
            0
        );

        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].new_count, 1);
        assert_eq!(events[0].body(), "Новое письмо · user@example.com");
        assert_eq!(events[0].title(), "RustMail");
    }

    #[tokio::test]
    async fn notifier_handles_multiple_accounts_and_sink_errors() {
        let sink = Arc::new(RecordingSink::default());
        let notifier = NewMailNotifier::new(sink.clone());
        let a = vec!["acc-a:1:7:10".to_string()];
        let b = vec!["acc-b:1:7:10".to_string()];
        assert_eq!(
            notifier.notify_if_new("acc-a", "a@example.com", &a).await,
            1
        );
        assert_eq!(
            notifier.notify_if_new("acc-b", "b@example.com", &b).await,
            1
        );
        assert_eq!(sink.events.lock().unwrap().len(), 2);

        let failing = NewMailNotifier::new(Arc::new(FailingSink));
        let keys = vec!["acc:1:7:11".to_string()];
        // Ошибка показа не паникует и не ломает подсчёт.
        assert_eq!(
            failing
                .notify_if_new("acc", "user@example.com", &keys)
                .await,
            1
        );
        assert_eq!(
            failing
                .notify_if_new("acc", "user@example.com", &keys)
                .await,
            0
        );
    }

    #[test]
    fn body_does_not_contain_subject_or_sender() {
        let event = NewMailEvent {
            account_id: "acc".into(),
            account_email: "user@example.com".into(),
            new_count: 3,
        };
        assert_eq!(event.body(), "Новых писем: 3 · user@example.com");
    }
}
