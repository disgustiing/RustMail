//! Порт почтового сервера: проверка подключения и получение списка папок.

use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::domain::account::ImapSecurity;
use crate::domain::mailbox::MailboxRole;
use crate::error::CoreResult;

/// Параметры подключения к IMAP-серверу (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapEndpoint {
    pub host: String,
    pub port: u16,
    pub security: ImapSecurity,
}

/// Учётные данные IMAP. Пароль не попадает в Debug и в логи.
#[derive(Clone, PartialEq, Eq)]
pub struct ImapCredentials {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for ImapCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapCredentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Папка, полученная от сервера через LIST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMailbox {
    /// Имя папки на сервере ровно в том виде, в каком его вернул сервер
    /// (включая modified UTF-7); используется как ключ идентификации.
    pub remote_key: String,
    /// Отображаемое имя (декодированный modified UTF-7).
    pub name: String,
    pub role: MailboxRole,
    pub delimiter: Option<String>,
}

#[async_trait]
pub trait ImapProbe: Send + Sync {
    /// Устанавливает защищённое соединение, проверяет credentials и возвращает
    /// список папок через LIST. Письма не загружаются.
    async fn probe(
        &self,
        endpoint: &ImapEndpoint,
        credentials: &ImapCredentials,
    ) -> CoreResult<Vec<RemoteMailbox>>;
}

/// Данные SELECT: идентификатор версии ящика и следующий UID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedMailbox {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub exists: u32,
}

/// Одно полученное письмо: серверный UID, флаги и сырой RFC 5322.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    pub uid: u32,
    pub flags: Vec<String>,
    pub raw: Vec<u8>,
}

/// Письмо, которое сервер прислал, но обработать его не удалось по размеру или
/// разбору. `uid == 0` — UID неизвестен, курсор папки за это письмо двигать нельзя.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchFailure {
    pub uid: u32,
    pub reason: String,
}

/// Результат инкрементального получения папки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOutcome {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub messages: Vec<FetchedMessage>,
    /// Сколько ответов FETCH не удалось разобрать (частичное получение).
    pub skipped: usize,
    /// Письма, отклонённые по размеру или разбору (не теряются молча).
    pub failures: Vec<FetchFailure>,
}

/// Список существующих UID выбранной папки без тел писем.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UidIndex {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub uids: Vec<u32>,
}

/// Запрос инкрементального получения новой почты из папки.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    /// UIDVALIDITY, сохранённая локально; `None` — первичная синхронизация.
    pub known_uid_validity: Option<u32>,
    /// Последний успешно сохранённый UID.
    pub last_uid: Option<u32>,
    /// При смене UIDVALIDITY первая порция ограничивается этим числом UID.
    pub reset_batch_size: u32,
    /// Явный ограниченный диапазон следующей порции нового поколения.
    pub uid_range: Option<(u32, u32)>,
}

/// Запрос сверки флагов существующих писем: `UID FETCH 1:* (UID FLAGS)`.
#[derive(Debug, Clone)]
pub struct FetchFlagsRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
}

/// UID и актуальные флаги письма на сервере (без тела).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFlags {
    pub uid: u32,
    pub flags: Vec<String>,
}

/// Запрос установки флага `\Seen` на сервере по UID письма.
#[derive(Debug, Clone)]
pub struct StoreSeenRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    pub uid: u32,
}

/// Запрос установки флага `\Seen` группе UID (массовое действие).
#[derive(Debug, Clone)]
pub struct StoreFlagsRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    pub uids: Vec<u32>,
}

/// Запрос перемещения писем по UID в другую папку (архив / корзина).
#[derive(Debug, Clone)]
pub struct MoveRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    pub uids: Vec<u32>,
    /// Имя папки-назначения в том виде, в каком его отдал сервер (remote_key).
    pub destination_remote_key: String,
}

/// Запрос постоянного удаления писем из папки по UID (`\Deleted` + EXPUNGE).
#[derive(Debug, Clone)]
pub struct DeleteRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    pub uids: Vec<u32>,
}

/// Cleanup of a RustMail-owned server draft. UID is only a hint: the adapter
/// checks UIDVALIDITY and the exact RFC Message-ID before deleting anything.
#[derive(Debug, Clone)]
pub struct DraftCopyRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    pub message_id: String,
    /// RustMail-owned headers identifying the exact APPEND attempt and bytes.
    pub operation_id: Option<String>,
    pub content_fingerprint: Option<String>,
    pub known_uid: Option<u32>,
    pub known_uid_validity: Option<u32>,
    /// False requires the searched unique copy to match the known UID and
    /// UIDVALIDITY (used when replacing a draft).
    pub allow_search_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftCopyLocation {
    pub uid_validity: u32,
    pub uid: u32,
}

#[async_trait]
pub trait ImapFetch: Send + Sync {
    /// SELECT папки и UID FETCH новых писем (UID > last_uid).
    async fn fetch_since(&self, request: FetchRequest) -> CoreResult<FetchOutcome>;

    /// SELECT и UID FETCH флагов для ограниченной по памяти замены поколения.
    async fn fetch_uid_index(&self, _request: FetchFlagsRequest) -> CoreResult<UidIndex> {
        Err(crate::error::CoreError::Unsupported(
            "IMAP-индекс UID не поддерживается",
        ))
    }

    /// `UID STORE <uid> +FLAGS.SILENT (\Seen)` после SELECT папки.
    async fn mark_seen(&self, request: StoreSeenRequest) -> CoreResult<()>;

    /// `UID STORE <uid1,uid2,...> +FLAGS.SILENT (\Seen)` после SELECT папки.
    async fn mark_seen_many(&self, request: StoreFlagsRequest) -> CoreResult<()>;

    /// `UID MOVE` (или `UID COPY` + `\Deleted` + `UID EXPUNGE`) в папку назначения.
    async fn move_messages(&self, request: MoveRequest) -> CoreResult<()>;

    /// `UID STORE +FLAGS.SILENT (\Deleted)` и затем `UID EXPUNGE`/`EXPUNGE`.
    /// Успех означает, что сервер принял обе команды.
    async fn delete_messages(&self, request: DeleteRequest) -> CoreResult<()>;

    /// Find a unique server draft by Message-ID, within the selected mailbox.
    async fn locate_draft_copy(
        &self,
        _request: DraftCopyRequest,
    ) -> CoreResult<Option<DraftCopyLocation>> {
        Err(crate::error::CoreError::Unsupported(
            "поиск IMAP-черновика не поддерживается",
        ))
    }

    /// Delete only after checking mailbox, current UIDVALIDITY and exact Message-ID.
    /// False means a complete search proved the copy is no longer in that mailbox.
    async fn delete_draft_copy(&self, _request: DraftCopyRequest) -> CoreResult<bool> {
        Err(crate::error::CoreError::Unsupported(
            "проверенное удаление IMAP-черновика не поддерживается",
        ))
    }

    /// `UID FETCH 1:* (UID FLAGS)` — свежие флаги всех писем папки без тел.
    /// По умолчанию пусто: реализации без поддержки флагов не ломаются.
    async fn fetch_flags(&self, _request: FetchFlagsRequest) -> CoreResult<Vec<RemoteFlags>> {
        Ok(Vec::new())
    }
}

/// Запрос на один цикл IMAP IDLE по выбранной папке (Этап 8.2).
#[derive(Debug, Clone)]
pub struct IdleWatchRequest {
    pub endpoint: ImapEndpoint,
    pub credentials: ImapCredentials,
    pub mailbox_remote_key: String,
    /// Максимальная длительность одного IDLE-ожидания (сервер вправе завершить
    /// IDLE раньше; RFC 2177 рекомендует не оставлять IDLE дольше ~29 минут).
    pub max_idle: Duration,
    /// Таймаут чтения сокета в ожидании: по его истечении цикл проверяет
    /// отмену и лимит времени, не отправляя серверу запросов.
    pub poll_timeout: Duration,
    /// Сигнал отмены: цикл завершает IDLE и закрывает соединение.
    pub cancel: Arc<AtomicBool>,
}

/// Итог одного цикла IDLE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleCycleOutcome {
    /// Цикл корректно завершён. `notified == true`, если пришло уведомление
    /// об изменении папки; `false` — истёк `max_idle`, сработала отмена или
    /// сервер сам завершил IDLE.
    Finished { notified: bool },
    /// Сервер не поддерживает IDLE — аккаунт остаётся на периодической синхронизации.
    Unsupported,
}

/// Порт наблюдения за папкой IMAP через IDLE.
#[async_trait]
pub trait ImapIdle: Send + Sync {
    /// Подключается, авторизуется, проверяет CAPABILITY на IDLE, выбирает
    /// папку и ждёт изменений. Письма не получает и не сохраняет.
    async fn idle_cycle(&self, request: IdleWatchRequest) -> CoreResult<IdleCycleOutcome>;
}

/// Порт загрузки готового MIME-письма в папку IMAP (например, «Отправленные»).
#[async_trait]
pub trait ImapAppend: Send + Sync {
    async fn append(
        &self,
        endpoint: &ImapEndpoint,
        credentials: &ImapCredentials,
        remote_key: &str,
        flags: &str,
        raw: &[u8],
    ) -> CoreResult<Option<u32>>;
}
