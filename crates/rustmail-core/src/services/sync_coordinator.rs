//! Единая координация синхронизации аккаунтов и папок (Этап 8.1).
//!
//! Ручные IPC-команды и фоновый менеджер делят одну эксклюзивную блокировку,
//! чтобы одна и та же операция IMAP не выполнялась параллельно. Пропуск
//! освобождает блокировку при любом исходе, включая отмену будущего и панику.

use std::sync::{Arc, Mutex};

/// Кто владеет текущей блокировкой синхронизации.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSource {
    Manual,
    Background,
}

#[derive(Debug, Default)]
struct BusyState {
    source: Option<SyncSource>,
}

/// Эксклюзивная блокировка синхронизации. Не держит внутри async-ожиданий:
/// состояние меняется атомарно под коротким `std::sync::Mutex`.
pub struct SyncCoordinator {
    state: Mutex<BusyState>,
}

impl Default for SyncCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncCoordinator {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BusyState::default()),
        }
    }

    /// Захватывает блокировку, если она свободна. Возвращает `None`, если
    /// синхронизация (ручная или фоновая) уже выполняется.
    pub fn try_acquire(self: &Arc<Self>, source: SyncSource) -> Option<SyncPermit> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.source.is_some() {
            return None;
        }
        state.source = Some(source);
        Some(SyncPermit {
            coordinator: Arc::clone(self),
            source,
        })
    }

    pub fn busy_source(&self) -> Option<SyncSource> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .source
    }

    pub fn is_busy(&self) -> bool {
        self.busy_source().is_some()
    }
}

/// Пропуск синхронизации; освобождает блокировку в `Drop`.
pub struct SyncPermit {
    coordinator: Arc<SyncCoordinator>,
    source: SyncSource,
}

impl SyncPermit {
    pub fn source(&self) -> SyncSource {
        self.source
    }
}

impl Drop for SyncPermit {
    fn drop(&mut self) {
        let mut state = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        state.source = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permit_is_exclusive_and_released_on_drop() {
        let coordinator = Arc::new(SyncCoordinator::new());
        let manual = coordinator.try_acquire(SyncSource::Manual);
        assert!(manual.is_some());
        assert!(coordinator.try_acquire(SyncSource::Background).is_none());
        assert_eq!(coordinator.busy_source(), Some(SyncSource::Manual));
        drop(manual);
        assert!(!coordinator.is_busy());
        let background = coordinator.try_acquire(SyncSource::Background);
        assert!(background.is_some());
        assert!(coordinator.try_acquire(SyncSource::Manual).is_none());
    }
}
