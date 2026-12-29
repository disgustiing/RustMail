//! Репозиторий писем: метаданные, метки, тела, вложения, синхронизация с message_search.

use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::adapters::newsletter::NewsletterMeta;
use crate::adapters::sqlite::{map_db_error, BlobRepo};
use crate::error::{CoreError, CoreResult};

/// Unicode-коллация без учёта регистра (включая кириллицу) для сортировки
/// отправителя и темы. Регистрируется в [`crate::db::open_pool`].
pub const MESSAGE_TEXT_COLLATION: &str = "RUSTMAIL_TEXT";

/// Порядок писем папки. Дубли по смыслу (новые = дата новые→старые,
/// старые = дата старые→новые) сведены в один режим каждый.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageSort {
    Newest,
    Oldest,
    UnreadFirst,
    ReadFirst,
    SenderAz,
    SubjectAz,
}

impl MessageSort {
    pub fn parse(raw: &str) -> CoreResult<Self> {
        match raw {
            "newest" => Ok(Self::Newest),
            "oldest" => Ok(Self::Oldest),
            "unread_first" => Ok(Self::UnreadFirst),
            "read_first" => Ok(Self::ReadFirst),
            "sender_az" => Ok(Self::SenderAz),
            "subject_az" => Ok(Self::SubjectAz),
            other => Err(CoreError::Invalid(format!(
                "неизвестная сортировка писем: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
            Self::UnreadFirst => "unread_first",
            Self::ReadFirst => "read_first",
            Self::SenderAz => "sender_az",
            Self::SubjectAz => "subject_az",
        }
    }

    /// Ключи ORDER BY. Отсутствующая дата (`sent_at <= 0`) всегда в конце.
    fn order_by(self) -> &'static str {
        const NEWEST: &str = "(m.sent_at <= 0) ASC, m.sent_at DESC, m.id DESC";
        match self {
            Self::Newest => NEWEST,
            Self::Oldest => "(m.sent_at <= 0) ASC, m.sent_at ASC, m.id ASC",
            Self::UnreadFirst => {
                "(m.flags & 1) ASC, (m.sent_at <= 0) ASC, m.sent_at DESC, m.id DESC"
            }
            Self::ReadFirst => {
                "(m.flags & 1) DESC, (m.sent_at <= 0) ASC, m.sent_at DESC, m.id DESC"
            }
            Self::SenderAz => concat!(
                "m.from_addr COLLATE RUSTMAIL_TEXT ASC, ",
                "(m.sent_at <= 0) ASC, m.sent_at DESC, m.id DESC"
            ),
            Self::SubjectAz => concat!(
                "m.subject COLLATE RUSTMAIL_TEXT ASC, ",
                "(m.sent_at <= 0) ASC, m.sent_at DESC, m.id DESC"
            ),
        }
    }
}

/// Фильтр списка писем. Выполняется в SQLite до keyset-пагинации, поэтому
/// работает совместно с любой сортировкой без пропусков и дубликатов.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageFilter {
    #[default]
    All,
    Unread,
    Read,
    WithAttachments,
    WithoutAttachments,
}

impl MessageFilter {
    pub fn parse(raw: &str) -> CoreResult<Self> {
        match raw {
            "all" => Ok(Self::All),
            "unread" => Ok(Self::Unread),
            "read" => Ok(Self::Read),
            "with_attachments" => Ok(Self::WithAttachments),
            "without_attachments" => Ok(Self::WithoutAttachments),
            other => Err(CoreError::Invalid(format!(
                "неизвестный фильтр списка писем: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unread => "unread",
            Self::Read => "read",
            Self::WithAttachments => "with_attachments",
            Self::WithoutAttachments => "without_attachments",
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Unread => " AND (m.flags & 1) = 0",
            Self::Read => " AND (m.flags & 1) = 1",
            Self::WithAttachments => " AND m.has_attachments = 1",
            Self::WithoutAttachments => " AND m.has_attachments = 0",
        }
    }
}

/// Непрозрачный курсор keyset-пагинации: последняя позиция предыдущей страницы.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCursor {
    pub sort: MessageSort,
    /// Фильтр, для которого выдан курсор; чужой курсор отклоняется.
    #[serde(default)]
    pub filter: MessageFilter,
    /// Значение поля текстовой сортировки (from_addr / subject).
    #[serde(default)]
    pub key: Option<String>,
    /// Бит прочитанности (flags & 1) для сортировок по непрочитанности.
    #[serde(default)]
    pub group: Option<i64>,
    /// 1, если дата отсутствует (sent_at <= 0).
    #[serde(default)]
    pub missing: i64,
    pub sent_at: i64,
    pub id: i64,
}

impl MessageCursor {
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn decode(raw: &str) -> CoreResult<Self> {
        serde_json::from_str(raw)
            .map_err(|_| CoreError::Invalid("некорректный курсор списка писем".into()))
    }

    fn from_record(sort: MessageSort, filter: MessageFilter, record: &MessageRecord) -> Self {
        Self {
            sort,
            filter,
            key: match sort {
                MessageSort::SenderAz => Some(record.from_addr.clone()),
                MessageSort::SubjectAz => Some(record.subject.clone()),
                _ => None,
            },
            group: match sort {
                MessageSort::UnreadFirst | MessageSort::ReadFirst => Some(record.flags & 1),
                _ => None,
            },
            missing: i64::from(record.sent_at <= 0),
            sent_at: record.sent_at,
            id: record.id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMessage {
    pub account_id: String,
    pub remote_uid: Option<i64>,
    pub remote_id: Option<String>,
    pub uid_validity: Option<i64>,
    pub rfc_message_id: Option<String>,
    pub thread_key: String,
    pub subject: String,
    pub from_addr: String,
    pub to_addr: String,
    pub cc_addr: String,
    pub sent_at: i64,
    pub size: i64,
    pub flags: i64,
    pub has_attachments: bool,
    pub has_remote_content: bool,
    pub snippet: String,
    pub blob_sha256: Option<String>,
    pub sanitizer_version: i64,
    pub newsletter: NewsletterMeta,
    pub newsletter_version: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct MessageRecord {
    pub id: i64,
    pub account_id: String,
    pub remote_uid: Option<i64>,
    pub remote_id: Option<String>,
    pub uid_validity: Option<i64>,
    pub rfc_message_id: Option<String>,
    pub thread_key: String,
    pub subject: String,
    pub from_addr: String,
    pub to_addr: String,
    pub cc_addr: String,
    pub sent_at: i64,
    pub size: i64,
    pub flags: i64,
    pub has_attachments: bool,
    pub has_remote_content: bool,
    pub snippet: String,
    pub blob_sha256: Option<String>,
    pub sanitizer_version: i64,
    pub list_id: Option<String>,
    pub list_name: Option<String>,
    pub unsub_https: Option<String>,
    pub unsub_mailto: Option<String>,
    pub unsub_one_click: bool,
    pub list_archive: Option<String>,
    pub is_newsletter: bool,
    pub newsletter_version: i64,
    pub created_at: i64,
}

impl MessageRecord {
    /// Восстанавливает нормализованные метаданные рассылки из колонок.
    pub fn newsletter_meta(&self) -> NewsletterMeta {
        NewsletterMeta {
            is_newsletter: self.is_newsletter,
            list_id: self.list_id.clone(),
            list_name: self.list_name.clone(),
            unsubscribe_https: self.unsub_https.clone(),
            unsubscribe_mailto: self.unsub_mailto.clone(),
            one_click: self.unsub_one_click,
            list_archive: self.list_archive.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, FromRow)]
pub struct MessageBodyRecord {
    pub message_id: i64,
    pub html_safe: Option<String>,
    pub text_plain: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAttachment {
    pub part_path: String,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub content_id: Option<String>,
    pub is_inline: bool,
    pub blob_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct AttachmentRecord {
    pub id: i64,
    pub message_id: i64,
    pub part_path: String,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub content_id: Option<String>,
    pub is_inline: bool,
    pub blob_sha256: Option<String>,
}

/// Подготовленная вне видимого кэша запись нового поколения IMAP-папки.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedImapMessage {
    pub message: NewMessage,
    pub html_safe: Option<String>,
    pub text_plain: String,
    pub attachments: Vec<NewAttachment>,
    pub raw_blob_size: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct ImapLocation {
    pub message_id: i64,
    pub mailbox_id: i64,
    pub uid_validity: i64,
    pub uid: i64,
}

#[derive(Debug, Clone)]
pub struct MessageRepo {
    pool: SqlitePool,
}

const MESSAGE_COLUMNS: &str = "id, account_id, remote_uid, remote_id, uid_validity, \
    rfc_message_id, thread_key, subject, from_addr, to_addr, cc_addr, sent_at, size, flags, \
    has_attachments, has_remote_content, snippet, blob_sha256, sanitizer_version, list_id, \
    list_name, unsub_https, unsub_mailto, unsub_one_click, list_archive, is_newsletter, \
    newsletter_version, created_at";

/// LIKE-шаблон для поиска писем по чистому email отправителя: в `from_addr`
/// хранится либо сам адрес, либо `Имя <адрес>`.
fn sender_like_pattern(email: &str) -> String {
    let escaped = email
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%<{}>", escaped.to_ascii_lowercase())
}

enum CursorBind {
    Int(i64),
    Text(String),
}

/// Условие keyset-пагинации строго повторяет ключи ORDER BY соответствующей
/// сортировки, поэтому граница страницы не пропускает и не дублирует письма.
fn cursor_predicate(
    sort: MessageSort,
    cursor: &MessageCursor,
) -> CoreResult<(String, Vec<CursorBind>)> {
    let desc_tail = "((m.sent_at <= 0) > ? OR ((m.sent_at <= 0) = ? AND \
         (m.sent_at < ? OR (m.sent_at = ? AND m.id < ?))))";
    let asc_tail = "((m.sent_at <= 0) > ? OR ((m.sent_at <= 0) = ? AND \
         (m.sent_at > ? OR (m.sent_at = ? AND m.id > ?))))";
    let tail_binds = |cursor: &MessageCursor| {
        vec![
            CursorBind::Int(cursor.missing),
            CursorBind::Int(cursor.missing),
            CursorBind::Int(cursor.sent_at),
            CursorBind::Int(cursor.sent_at),
            CursorBind::Int(cursor.id),
        ]
    };
    let (predicate, binds) = match sort {
        MessageSort::Newest => (desc_tail.to_string(), tail_binds(cursor)),
        MessageSort::Oldest => (asc_tail.to_string(), tail_binds(cursor)),
        MessageSort::UnreadFirst | MessageSort::ReadFirst => {
            let group = cursor
                .group
                .ok_or_else(|| CoreError::Invalid("в курсоре нет признака прочитанности".into()))?;
            let operator = if sort == MessageSort::UnreadFirst {
                ">"
            } else {
                "<"
            };
            let text =
                format!("((m.flags & 1) {operator} ? OR ((m.flags & 1) = ? AND {desc_tail}))");
            let binds = vec![
                CursorBind::Int(group),
                CursorBind::Int(group),
                CursorBind::Int(cursor.missing),
                CursorBind::Int(cursor.missing),
                CursorBind::Int(cursor.sent_at),
                CursorBind::Int(cursor.sent_at),
                CursorBind::Int(cursor.id),
            ];
            (text, binds)
        }
        MessageSort::SenderAz | MessageSort::SubjectAz => {
            let key = cursor
                .key
                .clone()
                .ok_or_else(|| CoreError::Invalid("в курсоре нет ключа сортировки".into()))?;
            let column = if sort == MessageSort::SenderAz {
                "m.from_addr"
            } else {
                "m.subject"
            };
            let text = format!(
                "(({column} COLLATE RUSTMAIL_TEXT) > (? COLLATE RUSTMAIL_TEXT) \
                 OR (({column} COLLATE RUSTMAIL_TEXT) = (? COLLATE RUSTMAIL_TEXT) \
                 AND ({desc_tail})))"
            );
            let binds = vec![
                CursorBind::Text(key.clone()),
                CursorBind::Text(key),
                CursorBind::Int(cursor.missing),
                CursorBind::Int(cursor.missing),
                CursorBind::Int(cursor.sent_at),
                CursorBind::Int(cursor.sent_at),
                CursorBind::Int(cursor.id),
            ];
            (text, binds)
        }
    };
    Ok((predicate, binds))
}

impl MessageRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> SqlitePool {
        self.pool.clone()
    }

    /// Вставляет письмо и строку message_search в одной транзакции.
    /// Если задан `blob_sha256`, вызывает [`BlobRepo::upsert_in_tx`], чтобы
    /// строка blobs и письмо появились атомарно (файл к этому моменту уже на диске).
    pub async fn create_with_blob(
        &self,
        message: &NewMessage,
        blob_size: Option<i64>,
    ) -> CoreResult<MessageRecord> {
        self.create_with_blob_at(message, blob_size, None).await
    }

    /// IMAP-письмо, его серверное расположение и видимая папка фиксируются вместе.
    pub async fn create_imap_with_blob(
        &self,
        message: &NewMessage,
        blob_size: Option<i64>,
        mailbox_id: i64,
    ) -> CoreResult<MessageRecord> {
        self.create_with_blob_at(message, blob_size, Some(mailbox_id))
            .await
    }

    async fn create_with_blob_at(
        &self,
        message: &NewMessage,
        blob_size: Option<i64>,
        imap_mailbox_id: Option<i64>,
    ) -> CoreResult<MessageRecord> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|err| map_db_error("транзакция создания письма", err))?;

        if let (Some(sha), Some(size)) = (&message.blob_sha256, blob_size) {
            BlobRepo::upsert_in_tx(&mut tx, sha, size, message.created_at).await?;
        }

        let result = sqlx::query(
            "INSERT INTO messages(account_id, remote_uid, remote_id, uid_validity, \
             rfc_message_id, thread_key, subject, from_addr, to_addr, cc_addr, sent_at, size, \
             flags, has_attachments, has_remote_content, snippet, blob_sha256, \
             sanitizer_version, created_at, list_id, list_name, unsub_https, unsub_mailto, \
             unsub_one_click, list_archive, is_newsletter, newsletter_version) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
             ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
        )
        .bind(&message.account_id)
        .bind(message.remote_uid)
        .bind(&message.remote_id)
        .bind(message.uid_validity)
        .bind(&message.rfc_message_id)
        .bind(&message.thread_key)
        .bind(&message.subject)
        .bind(&message.from_addr)
        .bind(&message.to_addr)
        .bind(&message.cc_addr)
        .bind(message.sent_at)
        .bind(message.size)
        .bind(message.flags)
        .bind(message.has_attachments)
        .bind(message.has_remote_content)
        .bind(&message.snippet)
        .bind(&message.blob_sha256)
        .bind(message.sanitizer_version)
        .bind(message.created_at)
        .bind(&message.newsletter.list_id)
        .bind(&message.newsletter.list_name)
        .bind(&message.newsletter.unsubscribe_https)
        .bind(&message.newsletter.unsubscribe_mailto)
        .bind(message.newsletter.one_click)
        .bind(&message.newsletter.list_archive)
        .bind(message.newsletter.is_newsletter)
        .bind(message.newsletter_version)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("создание письма", err))?;

        let id = result.last_insert_rowid();
        let recipients = format!("{} {}", message.to_addr, message.cc_addr);
        sqlx::query(
            "INSERT INTO message_search(rowid, subject, sender, recipients, body) \
             VALUES (?1, ?2, ?3, ?4, '')",
        )
        .bind(id)
        .bind(&message.subject)
        .bind(&message.from_addr)
        .bind(recipients)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("индексация письма для поиска", err))?;

        if let Some(mailbox_id) = imap_mailbox_id {
            let uid = message
                .remote_uid
                .filter(|value| *value > 0)
                .ok_or_else(|| CoreError::Invalid("у IMAP-письма нет UID".into()))?;
            let validity = message
                .uid_validity
                .filter(|value| *value > 0)
                .ok_or_else(|| CoreError::Invalid("у IMAP-письма нет UIDVALIDITY".into()))?;
            let owner: Option<String> =
                sqlx::query_scalar("SELECT account_id FROM mailboxes WHERE id = ?1")
                    .bind(mailbox_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|err| map_db_error("проверка папки IMAP-письма", err))?;
            if owner.as_deref() != Some(message.account_id.as_str()) {
                return Err(CoreError::Invalid(
                    "папка принадлежит другому аккаунту".into(),
                ));
            }
            sqlx::query(
                "INSERT INTO imap_locations(message_id, mailbox_id, uid_validity, uid) \
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(id)
            .bind(mailbox_id)
            .bind(validity)
            .bind(uid)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("создание расположения IMAP-письма", err))?;
            sqlx::query("INSERT INTO message_labels(message_id, mailbox_id) VALUES (?1, ?2)")
                .bind(id)
                .bind(mailbox_id)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("привязка IMAP-письма к папке", err))?;
        }

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация создания письма", err))?;

        self.get(id)
            .await?
            .ok_or_else(|| CoreError::Integrity("письмо не найдено после вставки".into()))
    }

    pub async fn create(&self, message: &NewMessage) -> CoreResult<MessageRecord> {
        self.create_with_blob(message, None).await
    }

    pub async fn find_by_rfc_message_id(
        &self,
        account_id: &str,
        rfc_message_id: &str,
    ) -> CoreResult<Option<MessageRecord>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages \
             WHERE account_id = ?1 AND rfc_message_id = ?2 AND remote_id IS NOT NULL \
             ORDER BY id DESC LIMIT 1"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(rfc_message_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск письма по Message-ID", err))
    }

    pub async fn get(&self, id: i64) -> CoreResult<Option<MessageRecord>> {
        let sql = format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = ?1");
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("чтение письма", err))
    }

    pub async fn find_by_remote_uid(
        &self,
        account_id: &str,
        mailbox_id: i64,
        uid_validity: i64,
        remote_uid: i64,
    ) -> CoreResult<Option<MessageRecord>> {
        sqlx::query_as::<_, MessageRecord>(
            "SELECT m.* FROM messages m \
             JOIN imap_locations loc ON loc.message_id = m.id \
             WHERE m.account_id = ?1 AND loc.mailbox_id = ?2 \
               AND loc.uid_validity = ?3 AND loc.uid = ?4 LIMIT 1",
        )
        .bind(account_id)
        .bind(mailbox_id)
        .bind(uid_validity)
        .bind(remote_uid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("поиск письма по UID", err))
    }

    /// Ищет письмо аккаунта по SHA-256 исходного EML-блоба (для узнавания
    /// письма, перемещённого на сервере в другую папку с новым UID).
    /// Ищет письмо аккаунта по провайдерскому id (Gmail message id).
    pub async fn find_by_remote_id(
        &self,
        account_id: &str,
        remote_id: &str,
    ) -> CoreResult<Option<MessageRecord>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages \
             WHERE account_id = ?1 AND remote_id = ?2 LIMIT 1"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(remote_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск письма по remote id", err))
    }

    pub async fn find_by_blob_sha(
        &self,
        account_id: &str,
        blob_sha256: &str,
    ) -> CoreResult<Option<MessageRecord>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages \
             WHERE account_id = ?1 AND blob_sha256 = ?2 ORDER BY id LIMIT 1"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(blob_sha256)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск письма по блобу", err))
    }

    /// После MOVE повторно связываем только однозначное письмо уже в папке
    /// назначения и без действующего IMAP-расположения.
    pub async fn find_relocatable_imap_by_blob(
        &self,
        account_id: &str,
        mailbox_id: i64,
        blob_sha256: &str,
    ) -> CoreResult<Option<MessageRecord>> {
        let candidates: Vec<MessageRecord> = sqlx::query_as(
            "SELECT m.* FROM messages m \
             JOIN message_labels l ON l.message_id = m.id \
             LEFT JOIN imap_locations loc ON loc.message_id = m.id \
             WHERE m.account_id = ?1 AND l.mailbox_id = ?2 AND m.blob_sha256 = ?3 \
               AND m.remote_id IS NULL AND loc.message_id IS NULL \
               AND (SELECT COUNT(*) FROM message_labels x WHERE x.message_id = m.id) = 1 \
             ORDER BY m.id LIMIT 2",
        )
        .bind(account_id)
        .bind(mailbox_id)
        .bind(blob_sha256)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("поиск перемещённого IMAP-письма", err))?;
        Ok((candidates.len() == 1)
            .then(|| candidates.into_iter().next())
            .flatten())
    }

    /// Переносит локальное письмо на новый серверный UID/UIDVALIDITY (после
    /// IMAP MOVE): строки вложений и тело сохраняются.
    pub async fn update_remote_location(
        &self,
        message_id: i64,
        mailbox_id: i64,
        remote_uid: i64,
        uid_validity: i64,
        flags: i64,
    ) -> CoreResult<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция расположения IMAP-письма", err))?;
        let result = sqlx::query(
            "UPDATE messages SET remote_uid = ?2, uid_validity = ?3, flags = ?4 WHERE id = ?1",
        )
        .bind(message_id)
        .bind(remote_uid)
        .bind(uid_validity)
        .bind(flags)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("обновление UID письма", err))?;
        if result.rows_affected() > 0 {
            sqlx::query(
                "INSERT INTO imap_locations(message_id, mailbox_id, uid_validity, uid) \
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT(message_id) DO UPDATE SET \
                 mailbox_id = excluded.mailbox_id, uid_validity = excluded.uid_validity, uid = excluded.uid",
            )
            .bind(message_id)
            .bind(mailbox_id)
            .bind(uid_validity)
            .bind(remote_uid)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("обновление расположения IMAP-письма", err))?;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация расположения IMAP-письма", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn imap_location(&self, message_id: i64) -> CoreResult<Option<ImapLocation>> {
        sqlx::query_as::<_, ImapLocation>(
            "SELECT message_id, mailbox_id, uid_validity, uid FROM imap_locations WHERE message_id = ?1",
        )
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение расположения IMAP-письма", err))
    }

    /// После MOVE прежний UID недействителен; новый узнаём при синхронизации назначения.
    pub async fn clear_imap_location(&self, message_id: i64) -> CoreResult<()> {
        sqlx::query("DELETE FROM imap_locations WHERE message_id = ?1")
            .bind(message_id)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("сброс прежнего UID IMAP-письма", err))?;
        Ok(())
    }

    /// Проверяет папку перед подготовкой нового поколения. Параллельный запуск
    /// использует другой run_id и не может удалить его подготовленные строки.
    pub async fn begin_imap_stage(&self, mailbox_id: i64, run_id: &str) -> CoreResult<()> {
        // Другой запуск может ещё готовить это же поколение. Его строки нельзя
        // стирать до проверки поколения и фиксации нашего запуска.
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailboxes WHERE id = ?1")
            .bind(mailbox_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|err| map_db_error("проверка папки для подготовки IMAP", err))?;
        if exists != 1 || run_id.is_empty() {
            return Err(CoreError::Invalid(
                "некорректная подготовка IMAP-папки".into(),
            ));
        }
        Ok(())
    }

    pub async fn stage_imap_message(
        &self,
        run_id: &str,
        mailbox_id: i64,
        prepared: &StagedImapMessage,
    ) -> CoreResult<()> {
        let uid = prepared
            .message
            .remote_uid
            .filter(|value| *value > 0)
            .ok_or_else(|| CoreError::Invalid("у подготовленного IMAP-письма нет UID".into()))?;
        let payload = serde_json::to_vec(prepared)
            .map_err(|_| CoreError::Storage("не удалось подготовить IMAP-письмо".into()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция подготовки IMAP-письма", err))?;
        sqlx::query(
            "INSERT INTO imap_sync_stage(run_id, mailbox_id, uid, payload) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(run_id)
        .bind(mailbox_id)
        .bind(uid)
        .bind(payload)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("подготовка IMAP-письма", err))?;
        let raw_sha = prepared.message.blob_sha256.as_deref().ok_or_else(|| {
            CoreError::Integrity("у подготовленного IMAP-письма нет блоба".into())
        })?;
        for sha in std::iter::once(raw_sha).chain(
            prepared
                .attachments
                .iter()
                .filter_map(|item| item.blob_sha256.as_deref()),
        ) {
            sqlx::query("INSERT OR IGNORE INTO imap_stage_blobs(run_id, mailbox_id, sha256) VALUES (?1, ?2, ?3)")
                .bind(run_id)
                .bind(mailbox_id)
                .bind(sha)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("защита подготовленного IMAP-блоба", err))?;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация подготовки IMAP-письма", err))?;
        Ok(())
    }

    pub async fn clear_imap_stage(&self, run_id: &str) -> CoreResult<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция очистки подготовки IMAP", err))?;
        sqlx::query("DELETE FROM imap_stage_blobs WHERE run_id = ?1")
            .bind(run_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка ссылок подготовки IMAP", err))?;
        sqlx::query("DELETE FROM imap_sync_stage WHERE run_id = ?1")
            .bind(run_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка подготовки IMAP-папки", err))?;
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация очистки подготовки IMAP", err))?;
        Ok(())
    }

    /// Меняет поколение папки вместе с письмами, связями, поиском и курсором.
    /// До COMMIT другие соединения продолжают видеть старое поколение.
    #[allow(clippy::too_many_arguments)]
    pub async fn replace_imap_generation(
        &self,
        run_id: &str,
        account_id: &str,
        mailbox_id: i64,
        old_validity: i64,
        new_validity: i64,
        uid_next: i64,
        last_uid: Option<i64>,
        now: i64,
    ) -> CoreResult<(usize, usize, i64, i64)> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|err| map_db_error("транзакция смены UIDVALIDITY", err))?;
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT uid_validity FROM mailboxes WHERE id = ?1 AND account_id = ?2",
        )
        .bind(mailbox_id)
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| map_db_error("проверка поколения IMAP-папки", err))?;
        if current != Some(old_validity) {
            return Err(CoreError::Integrity(
                "поколение IMAP-папки изменилось во время подготовки".into(),
            ));
        }
        let deleted: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM message_labels WHERE mailbox_id = ?1")
                .bind(mailbox_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|err| map_db_error("подсчёт старого поколения IMAP-папки", err))?;

        // Сначала убираем поисковые строки только для писем без других папок.
        sqlx::query(
            "DELETE FROM message_search WHERE rowid IN (
             SELECT m.id FROM messages m JOIN message_labels l ON l.message_id = m.id
             WHERE l.mailbox_id = ?1 AND m.account_id = ?2 AND m.remote_id IS NULL
             AND (SELECT COUNT(*) FROM message_labels x WHERE x.message_id = m.id) = 1)",
        )
        .bind(mailbox_id)
        .bind(account_id)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("очистка поиска старого поколения", err))?;
        sqlx::query(
            "DELETE FROM messages WHERE id IN (
             SELECT m.id FROM messages m JOIN message_labels l ON l.message_id = m.id
             WHERE l.mailbox_id = ?1 AND m.account_id = ?2 AND m.remote_id IS NULL
             AND (SELECT COUNT(*) FROM message_labels x WHERE x.message_id = m.id) = 1)",
        )
        .bind(mailbox_id)
        .bind(account_id)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("удаление старого поколения IMAP-папки", err))?;
        sqlx::query("DELETE FROM imap_locations WHERE mailbox_id = ?1")
            .bind(mailbox_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("снятие прежних IMAP-расположений", err))?;
        sqlx::query("DELETE FROM message_labels WHERE mailbox_id = ?1")
            .bind(mailbox_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("снятие прежних связей с IMAP-папкой", err))?;

        let mut stored = 0usize;
        let mut after_uid = 0i64;
        loop {
            let page: Vec<(i64, Vec<u8>)> = sqlx::query_as(
                "SELECT uid, payload FROM imap_sync_stage \
                 WHERE run_id = ?1 AND mailbox_id = ?2 AND uid > ?3 ORDER BY uid LIMIT 16",
            )
            .bind(run_id)
            .bind(mailbox_id)
            .bind(after_uid)
            .fetch_all(&mut *tx)
            .await
            .map_err(|err| map_db_error("чтение подготовленных IMAP-писем", err))?;
            if page.is_empty() {
                break;
            }
            for (uid, payload) in page {
                after_uid = uid;
                let prepared: StagedImapMessage =
                    serde_json::from_slice(&payload).map_err(|_| {
                        CoreError::Integrity("подготовленное IMAP-письмо повреждено".into())
                    })?;
                let message = &prepared.message;
                if message.account_id != account_id
                    || message.remote_uid != Some(uid)
                    || message.uid_validity != Some(new_validity)
                    || message.remote_id.is_some()
                {
                    return Err(CoreError::Integrity(
                        "подготовленное IMAP-письмо не соответствует папке".into(),
                    ));
                }
                if let Some(sha) = &message.blob_sha256 {
                    BlobRepo::upsert_in_tx(&mut tx, sha, prepared.raw_blob_size, now).await?;
                }
                let result = sqlx::query(
                    "INSERT INTO messages(account_id, remote_uid, remote_id, uid_validity, \
                     rfc_message_id, thread_key, subject, from_addr, to_addr, cc_addr, sent_at, size, \
                     flags, has_attachments, has_remote_content, snippet, blob_sha256, \
                     sanitizer_version, created_at, list_id, list_name, unsub_https, unsub_mailto, \
                     unsub_one_click, list_archive, is_newsletter, newsletter_version) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
                     ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
                )
                .bind(&message.account_id)
                .bind(message.remote_uid)
                .bind(&message.remote_id)
                .bind(message.uid_validity)
                .bind(&message.rfc_message_id)
                .bind(&message.thread_key)
                .bind(&message.subject)
                .bind(&message.from_addr)
                .bind(&message.to_addr)
                .bind(&message.cc_addr)
                .bind(message.sent_at)
                .bind(message.size)
                .bind(message.flags)
                .bind(message.has_attachments)
                .bind(message.has_remote_content)
                .bind(&message.snippet)
                .bind(&message.blob_sha256)
                .bind(message.sanitizer_version)
                .bind(message.created_at)
                .bind(&message.newsletter.list_id)
                .bind(&message.newsletter.list_name)
                .bind(&message.newsletter.unsubscribe_https)
                .bind(&message.newsletter.unsubscribe_mailto)
                .bind(message.newsletter.one_click)
                .bind(&message.newsletter.list_archive)
                .bind(message.newsletter.is_newsletter)
                .bind(message.newsletter_version)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("запись нового IMAP-письма", err))?;
                let id = result.last_insert_rowid();
                sqlx::query(
                    "INSERT INTO message_search(rowid, subject, sender, recipients, body) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .bind(id)
                .bind(&message.subject)
                .bind(&message.from_addr)
                .bind(format!("{} {}", message.to_addr, message.cc_addr))
                .bind(&prepared.text_plain)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("поиск нового IMAP-письма", err))?;
                sqlx::query(
                    "INSERT INTO message_bodies(message_id, html_safe, text_plain) VALUES (?1, ?2, ?3)",
                )
                .bind(id)
                .bind(&prepared.html_safe)
                .bind(&prepared.text_plain)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("тело нового IMAP-письма", err))?;
                for attachment in &prepared.attachments {
                    if let Some(sha) = &attachment.blob_sha256 {
                        BlobRepo::upsert_in_tx(&mut tx, sha, attachment.size, now).await?;
                    }
                    sqlx::query(
                        "INSERT INTO attachments(message_id, part_path, filename, mime, size, content_id, is_inline, blob_sha256) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    )
                    .bind(id)
                    .bind(&attachment.part_path)
                    .bind(&attachment.filename)
                    .bind(&attachment.mime)
                    .bind(attachment.size)
                    .bind(&attachment.content_id)
                    .bind(attachment.is_inline)
                    .bind(&attachment.blob_sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(|err| map_db_error("вложение нового IMAP-письма", err))?;
                }
                sqlx::query(
                    "INSERT INTO imap_locations(message_id, mailbox_id, uid_validity, uid) VALUES (?1, ?2, ?3, ?4)",
                )
                .bind(id)
                .bind(mailbox_id)
                .bind(new_validity)
                .bind(uid)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("расположение нового IMAP-письма", err))?;
                sqlx::query("INSERT INTO message_labels(message_id, mailbox_id) VALUES (?1, ?2)")
                    .bind(id)
                    .bind(mailbox_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|err| map_db_error("связь нового IMAP-письма с папкой", err))?;
                stored += 1;
            }
        }
        let (total, unread): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN (m.flags & 1) = 0 THEN 1 ELSE 0 END), 0) \
             FROM messages m JOIN message_labels l ON l.message_id = m.id WHERE l.mailbox_id = ?1",
        )
        .bind(mailbox_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| map_db_error("счётчики нового поколения IMAP-папки", err))?;
        let updated = sqlx::query(
            "UPDATE mailboxes SET uid_validity = ?3, uid_next = ?4, last_uid = ?5, \
             last_sync_at = ?6, total_count = ?7, unread_count = ?8 \
             WHERE id = ?1 AND account_id = ?2 AND uid_validity = ?9",
        )
        .bind(mailbox_id)
        .bind(account_id)
        .bind(new_validity)
        .bind(uid_next)
        .bind(last_uid)
        .bind(now)
        .bind(total)
        .bind(unread)
        .bind(old_validity)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("курсор нового поколения IMAP-папки", err))?;
        if updated.rows_affected() != 1 {
            return Err(CoreError::Integrity(
                "поколение IMAP-папки изменилось до фиксации".into(),
            ));
        }
        sqlx::query("DELETE FROM imap_stage_blobs WHERE mailbox_id = ?1")
            .bind(mailbox_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка ссылок завершённой подготовки IMAP", err))?;
        sqlx::query("DELETE FROM imap_sync_stage WHERE mailbox_id = ?1")
            .bind(mailbox_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка завершённой подготовки IMAP-папки", err))?;
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация нового поколения IMAP-папки", err))?;
        Ok((deleted as usize, stored, total, unread))
    }

    /// Удаляет все письма, привязанные к папке (при смене UIDVALIDITY).
    pub async fn delete_by_mailbox(&self, mailbox_id: i64) -> CoreResult<usize> {
        let ids: Vec<(i64,)> =
            sqlx::query_as("SELECT DISTINCT message_id FROM message_labels WHERE mailbox_id = ?1")
                .bind(mailbox_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|err| map_db_error("список писем папки для удаления", err))?;
        let mut deleted = 0;
        for (id,) in ids {
            if self.delete(id).await? {
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    pub async fn list_by_account(
        &self,
        account_id: &str,
        limit: i64,
        offset: i64,
    ) -> CoreResult<Vec<MessageRecord>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE account_id = ?1 \
             ORDER BY sent_at DESC, id DESC LIMIT ?2 OFFSET ?3"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список писем аккаунта", err))
    }

    pub async fn count_by_mailbox(&self, mailbox_id: i64) -> CoreResult<(i64, i64)> {
        let row: (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN (m.flags & 1) = 0 THEN 1 ELSE 0 END), 0) \
             FROM messages m JOIN message_labels l ON l.message_id = m.id \
             WHERE l.mailbox_id = ?1",
        )
        .bind(mailbox_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|err| map_db_error("подсчёт писем папки", err))?;
        Ok(row)
    }

    pub async fn list_by_mailbox(
        &self,
        mailbox_id: i64,
        limit: i64,
        offset: i64,
    ) -> CoreResult<Vec<MessageRecord>> {
        let columns = MESSAGE_COLUMNS
            .split(", ")
            .map(|column| format!("m.{column}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {columns} FROM messages m \
             JOIN message_labels l ON l.message_id = m.id \
             WHERE l.mailbox_id = ?1 ORDER BY m.sent_at DESC, m.id DESC LIMIT ?2 OFFSET ?3"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(mailbox_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список писем папки", err))
    }

    /// Страница писем папки в выбранном порядке (keyset-пагинация по курсору).
    /// Возвращает записи страницы и признак, есть ли ещё письма после неё.
    /// Курсор привязан к сортировке: чужой курсор отклоняется, а не смешивает
    /// результаты разных запросов.
    pub async fn list_page(
        &self,
        mailbox_id: i64,
        sort: MessageSort,
        cursor: Option<&MessageCursor>,
        limit: i64,
    ) -> CoreResult<(Vec<MessageRecord>, bool)> {
        self.list_page_filtered(mailbox_id, sort, MessageFilter::All, cursor, limit)
            .await
    }

    /// Страница писем папки с фильтром (SQLite WHERE до keyset-пагинации).
    pub async fn list_page_filtered(
        &self,
        mailbox_id: i64,
        sort: MessageSort,
        filter: MessageFilter,
        cursor: Option<&MessageCursor>,
        limit: i64,
    ) -> CoreResult<(Vec<MessageRecord>, bool)> {
        let limit = limit.clamp(1, 500);
        let columns = MESSAGE_COLUMNS
            .split(", ")
            .map(|column| format!("m.{column}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut binds = vec![CursorBind::Int(mailbox_id)];
        let cursor_sql = match cursor {
            Some(cursor) => {
                if cursor.sort != sort {
                    return Err(CoreError::Invalid(
                        "курсор не соответствует выбранной сортировке".into(),
                    ));
                }
                if cursor.filter != filter {
                    return Err(CoreError::Invalid(
                        "курсор не соответствует выбранному фильтру".into(),
                    ));
                }
                let (predicate, cursor_binds) = cursor_predicate(sort, cursor)?;
                binds.extend(cursor_binds);
                format!(" AND {predicate}")
            }
            None => String::new(),
        };
        binds.push(CursorBind::Int(limit + 1));
        let filter_sql = filter.sql();
        let sql = format!(
            "SELECT {columns} FROM messages m \
             JOIN message_labels l ON l.message_id = m.id \
             WHERE l.mailbox_id = ?{filter_sql}{cursor_sql} ORDER BY {} LIMIT ?",
            sort.order_by()
        );
        let mut query = sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()));
        for bind in binds {
            query = match bind {
                CursorBind::Int(value) => query.bind(value),
                CursorBind::Text(value) => query.bind(value),
            };
        }
        let mut rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("страница писем папки", err))?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        Ok((rows, has_more))
    }

    /// Курсор для последней записи страницы (None — страница пуста или конца нет).
    pub fn cursor_from(sort: MessageSort, record: &MessageRecord) -> MessageCursor {
        MessageCursor::from_record(sort, MessageFilter::All, record)
    }

    /// Курсор, привязанный к сортировке и фильтру.
    pub fn cursor_from_filtered(
        sort: MessageSort,
        filter: MessageFilter,
        record: &MessageRecord,
    ) -> MessageCursor {
        MessageCursor::from_record(sort, filter, record)
    }

    /// id непрочитанных писем папки (для массовой отметки Gmail `UNREAD`).
    pub async fn unread_ids_in_mailbox(&self, mailbox_id: i64) -> CoreResult<Vec<i64>> {
        let seen = i64::from(crate::domain::message::Flags::SEEN.bits());
        sqlx::query_scalar(
            "SELECT m.id FROM messages m JOIN message_labels ml ON ml.message_id = m.id \
             WHERE ml.mailbox_id = ?1 AND (m.flags & ?2) = 0 ORDER BY m.id",
        )
        .bind(mailbox_id)
        .bind(seen)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("список непрочитанных писем папки", err))
    }

    /// Письма папки с данным UIDVALIDITY и удалёнными UID (для сверки флагов).
    pub async fn list_for_flag_sync(
        &self,
        account_id: &str,
        mailbox_id: i64,
        uid_validity: i64,
    ) -> CoreResult<Vec<(i64, i64, i64)>> {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT m.id, loc.uid, m.flags FROM messages m \
             JOIN imap_locations loc ON loc.message_id = m.id \
             WHERE m.account_id = ?1 AND loc.mailbox_id = ?2 AND loc.uid_validity = ?3",
        )
        .bind(account_id)
        .bind(mailbox_id)
        .bind(uid_validity)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("список писем для сверки флагов", err))
    }

    /// Обновляет метаданные письма и синхронно правит message_search (триггеры — FTS5).
    pub async fn update(&self, message: &MessageRecord) -> CoreResult<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция обновления письма", err))?;

        let result = sqlx::query(
            "UPDATE messages SET remote_uid = ?2, remote_id = ?3, uid_validity = ?4, \
             rfc_message_id = ?5, thread_key = ?6, subject = ?7, from_addr = ?8, to_addr = ?9, \
             cc_addr = ?10, sent_at = ?11, size = ?12, flags = ?13, has_attachments = ?14, \
             has_remote_content = ?15, snippet = ?16, blob_sha256 = ?17, \
             sanitizer_version = ?18 WHERE id = ?1",
        )
        .bind(message.id)
        .bind(message.remote_uid)
        .bind(&message.remote_id)
        .bind(message.uid_validity)
        .bind(&message.rfc_message_id)
        .bind(&message.thread_key)
        .bind(&message.subject)
        .bind(&message.from_addr)
        .bind(&message.to_addr)
        .bind(&message.cc_addr)
        .bind(message.sent_at)
        .bind(message.size)
        .bind(message.flags)
        .bind(message.has_attachments)
        .bind(message.has_remote_content)
        .bind(&message.snippet)
        .bind(&message.blob_sha256)
        .bind(message.sanitizer_version)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("обновление письма", err))?;

        if result.rows_affected() == 0 {
            tx.rollback()
                .await
                .map_err(|err| map_db_error("откат обновления письма", err))?;
            return Ok(false);
        }

        let recipients = format!("{} {}", message.to_addr, message.cc_addr);
        sqlx::query(
            "UPDATE message_search SET subject = ?2, sender = ?3, recipients = ?4 \
             WHERE rowid = ?1",
        )
        .bind(message.id)
        .bind(&message.subject)
        .bind(&message.from_addr)
        .bind(recipients)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("обновление поискового индекса письма", err))?;

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация обновления письма", err))?;
        Ok(true)
    }

    /// Удаляет письмо и его строку message_search (каскадом — метки, тело, вложения).
    pub async fn delete(&self, id: i64) -> CoreResult<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция удаления письма", err))?;

        sqlx::query("DELETE FROM message_search WHERE rowid = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("удаление поисковой записи", err))?;

        let result = sqlx::query("DELETE FROM messages WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("удаление письма", err))?;

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация удаления письма", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn add_label(&self, message_id: i64, mailbox_id: i64) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO message_labels(message_id, mailbox_id) VALUES (?1, ?2) \
             ON CONFLICT(message_id, mailbox_id) DO NOTHING",
        )
        .bind(message_id)
        .bind(mailbox_id)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("добавление метки", err))?;
        Ok(())
    }

    pub async fn remove_label(&self, message_id: i64, mailbox_id: i64) -> CoreResult<bool> {
        let result =
            sqlx::query("DELETE FROM message_labels WHERE message_id = ?1 AND mailbox_id = ?2")
                .bind(message_id)
                .bind(mailbox_id)
                .execute(&self.pool)
                .await
                .map_err(|err| map_db_error("удаление метки", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Заменяет набор меток письма одной транзакцией.
    pub async fn set_labels(&self, message_id: i64, mailbox_ids: &[i64]) -> CoreResult<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция меток", err))?;
        sqlx::query("DELETE FROM message_labels WHERE message_id = ?1")
            .bind(message_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка меток", err))?;
        for mailbox_id in mailbox_ids {
            sqlx::query(
                "INSERT INTO message_labels(message_id, mailbox_id) VALUES (?1, ?2) \
                 ON CONFLICT(message_id, mailbox_id) DO NOTHING",
            )
            .bind(message_id)
            .bind(mailbox_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("установка метки", err))?;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация меток", err))?;
        Ok(())
    }

    pub async fn labels_for_message(&self, message_id: i64) -> CoreResult<Vec<i64>> {
        sqlx::query_scalar(
            "SELECT mailbox_id FROM message_labels WHERE message_id = ?1 ORDER BY mailbox_id",
        )
        .bind(message_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение меток", err))
    }

    /// Запоминает папку-источник письма, перемещённого в корзину. Ключ —
    /// аккаунт и SHA-256 сырого письма: после IMAP MOVE UID меняется, хэш — нет.
    pub async fn set_trash_origin(
        &self,
        account_id: &str,
        raw_sha256: &str,
        origin_mailbox_id: i64,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO trash_origins(account_id, raw_sha256, origin_mailbox_id, created_at) \
             VALUES (?1, ?2, ?3, strftime('%s','now')) \
             ON CONFLICT(account_id, raw_sha256) \
             DO UPDATE SET origin_mailbox_id = excluded.origin_mailbox_id, \
                           created_at = excluded.created_at",
        )
        .bind(account_id)
        .bind(raw_sha256)
        .bind(origin_mailbox_id)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("запись происхождения корзины", err))?;
        Ok(())
    }

    pub async fn trash_origin(
        &self,
        account_id: &str,
        raw_sha256: &str,
    ) -> CoreResult<Option<i64>> {
        sqlx::query_scalar(
            "SELECT origin_mailbox_id FROM trash_origins \
             WHERE account_id = ?1 AND raw_sha256 = ?2",
        )
        .bind(account_id)
        .bind(raw_sha256)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение происхождения корзины", err))
    }

    pub async fn clear_trash_origin(&self, account_id: &str, raw_sha256: &str) -> CoreResult<()> {
        sqlx::query("DELETE FROM trash_origins WHERE account_id = ?1 AND raw_sha256 = ?2")
            .bind(account_id)
            .bind(raw_sha256)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("очистка происхождения корзины", err))?;
        Ok(())
    }

    /// Сохраняет тело письма и обновляет текст для поиска в той же транзакции.
    pub async fn upsert_body(
        &self,
        message_id: i64,
        html_safe: Option<&str>,
        text_plain: Option<&str>,
    ) -> CoreResult<MessageBodyRecord> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция тела письма", err))?;

        sqlx::query(
            "INSERT INTO message_bodies(message_id, html_safe, text_plain) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(message_id) DO UPDATE SET html_safe = excluded.html_safe, \
             text_plain = excluded.text_plain",
        )
        .bind(message_id)
        .bind(html_safe)
        .bind(text_plain)
        .execute(&mut *tx)
        .await
        .map_err(|err| map_db_error("сохранение тела письма", err))?;

        sqlx::query("UPDATE message_search SET body = ?2 WHERE rowid = ?1")
            .bind(message_id)
            .bind(text_plain.unwrap_or(""))
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("обновление текста поиска", err))?;

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация тела письма", err))?;

        self.get_body(message_id)
            .await?
            .ok_or_else(|| CoreError::Integrity("тело письма не найдено после вставки".into()))
    }

    pub async fn get_body(&self, message_id: i64) -> CoreResult<Option<MessageBodyRecord>> {
        sqlx::query_as::<_, MessageBodyRecord>(
            "SELECT message_id, html_safe, text_plain FROM message_bodies WHERE message_id = ?1",
        )
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение тела письма", err))
    }

    /// Заменяет метаданные вложений письма одной транзакцией.
    pub async fn set_sanitizer_version(&self, message_id: i64, version: i64) -> CoreResult<()> {
        sqlx::query("UPDATE messages SET sanitizer_version = ?2 WHERE id = ?1")
            .bind(message_id)
            .bind(version)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("обновление версии санитайзера", err))?;
        Ok(())
    }

    /// Сохраняет результат повторного разбора: версию санитайзера и признак
    /// наличия вложений (скрепка в списке писем).
    pub async fn set_parse_state(
        &self,
        message_id: i64,
        version: i64,
        has_attachments: bool,
    ) -> CoreResult<()> {
        sqlx::query(
            "UPDATE messages SET sanitizer_version = ?2, has_attachments = ?3 WHERE id = ?1",
        )
        .bind(message_id)
        .bind(version)
        .bind(has_attachments)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление состояния разбора", err))?;
        Ok(())
    }

    /// Сохраняет нормализованные метаданные рассылки (разбор List-* заголовков).
    pub async fn set_newsletter_meta(
        &self,
        message_id: i64,
        version: i64,
        meta: &NewsletterMeta,
    ) -> CoreResult<()> {
        sqlx::query(
            "UPDATE messages SET list_id = ?2, list_name = ?3, unsub_https = ?4, \
             unsub_mailto = ?5, unsub_one_click = ?6, list_archive = ?7, \
             is_newsletter = ?8, newsletter_version = ?9 WHERE id = ?1",
        )
        .bind(message_id)
        .bind(&meta.list_id)
        .bind(&meta.list_name)
        .bind(&meta.unsubscribe_https)
        .bind(&meta.unsubscribe_mailto)
        .bind(meta.one_click)
        .bind(&meta.list_archive)
        .bind(meta.is_newsletter)
        .bind(version)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление метаданных рассылки", err))?;
        Ok(())
    }

    /// Количество писем аккаунта по List-ID либо (fallback) по адресу отправителя.
    pub async fn count_by_newsletter(
        &self,
        account_id: &str,
        list_id: Option<&str>,
        sender: Option<&str>,
    ) -> CoreResult<i64> {
        let value = match (list_id, sender) {
            (Some(id), _) => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM messages WHERE account_id = ?1 AND list_id = ?2",
                )
                .bind(account_id)
                .bind(id)
                .fetch_one(&self.pool)
                .await
            }
            (None, Some(address)) => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM messages WHERE account_id = ?1 \
                     AND (LOWER(from_addr) = LOWER(?2) OR LOWER(from_addr) LIKE ?3 ESCAPE '\\')",
                )
                .bind(account_id)
                .bind(address)
                .bind(sender_like_pattern(address))
                .fetch_one(&self.pool)
                .await
            }
            (None, None) => return Ok(0),
        }
        .map_err(|err| map_db_error("подсчёт писем рассылки", err))?;
        Ok(value)
    }

    /// Письма аккаунта по List-ID либо (fallback) по нормализованному адресу
    /// отправителя, от новых к старым. Отдельная копия списка не создаётся:
    /// возвращаются те же записи писем, что и в обычном списке.
    pub async fn list_by_newsletter(
        &self,
        account_id: &str,
        list_id: Option<&str>,
        sender: Option<&str>,
        limit: i64,
    ) -> CoreResult<Vec<MessageRecord>> {
        let limit = limit.clamp(1, 500);
        let sql = match (list_id, sender) {
            (Some(_), _) => format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages \
                 WHERE account_id = ?1 AND list_id = ?2 \
                 ORDER BY sent_at DESC, id DESC LIMIT ?3"
            ),
            (None, Some(_)) => format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages \
                 WHERE account_id = ?1 AND (LOWER(from_addr) = LOWER(?2) \
                 OR LOWER(from_addr) LIKE ?3 ESCAPE '\\') \
                 ORDER BY sent_at DESC, id DESC LIMIT ?4"
            ),
            (None, None) => return Ok(Vec::new()),
        };
        let query =
            sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str())).bind(account_id);
        let query = match (list_id, sender) {
            (Some(id), _) => query.bind(Some(id)).bind(limit),
            (None, Some(address)) => query
                .bind(address)
                .bind(sender_like_pattern(address))
                .bind(limit),
            (None, None) => return Ok(Vec::new()),
        };
        query
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список писем рассылки", err))
    }

    pub async fn replace_attachments(
        &self,
        message_id: i64,
        attachments: &[NewAttachment],
    ) -> CoreResult<Vec<AttachmentRecord>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция вложений", err))?;

        sqlx::query("DELETE FROM attachments WHERE message_id = ?1")
            .bind(message_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("очистка вложений", err))?;

        let now = chrono::Utc::now().timestamp();
        for attachment in attachments {
            if let Some(sha) = &attachment.blob_sha256 {
                BlobRepo::upsert_in_tx(&mut tx, sha, attachment.size, now).await?;
            }
            sqlx::query(
                "INSERT INTO attachments(message_id, part_path, filename, mime, size, content_id, is_inline, blob_sha256) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .bind(message_id)
            .bind(&attachment.part_path)
            .bind(&attachment.filename)
            .bind(&attachment.mime)
            .bind(attachment.size)
            .bind(&attachment.content_id)
            .bind(attachment.is_inline)
            .bind(&attachment.blob_sha256)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("сохранение вложения", err))?;
        }

        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация вложений", err))?;

        self.attachments_for_message(message_id).await
    }

    pub async fn attachments_for_message(
        &self,
        message_id: i64,
    ) -> CoreResult<Vec<AttachmentRecord>> {
        sqlx::query_as::<_, AttachmentRecord>(
            "SELECT id, message_id, part_path, filename, mime, size, content_id, is_inline, \
             blob_sha256 FROM attachments WHERE message_id = ?1 ORDER BY id",
        )
        .bind(message_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение вложений", err))
    }

    pub async fn get_attachment(&self, id: i64) -> CoreResult<Option<AttachmentRecord>> {
        sqlx::query_as::<_, AttachmentRecord>(
            "SELECT id, message_id, part_path, filename, mime, size, content_id, is_inline, \
             blob_sha256 FROM attachments WHERE id = ?1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| map_db_error("чтение вложения", err))
    }

    pub async fn update_flags(&self, message_id: i64, flags: i64) -> CoreResult<bool> {
        let result = sqlx::query("UPDATE messages SET flags = ?2 WHERE id = ?1")
            .bind(message_id)
            .bind(flags)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("обновление флагов письма", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mailbox_ids_for_message(&self, message_id: i64) -> CoreResult<Vec<i64>> {
        self.labels_for_message(message_id).await
    }

    /// Все письма папки без лимита (для массовых действий).
    pub async fn list_all_by_mailbox(&self, mailbox_id: i64) -> CoreResult<Vec<MessageRecord>> {
        let columns = MESSAGE_COLUMNS
            .split(", ")
            .map(|column| format!("m.{column}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {columns} FROM messages m \
             JOIN message_labels l ON l.message_id = m.id \
             WHERE l.mailbox_id = ?1 ORDER BY m.sent_at DESC, m.id DESC"
        );
        sqlx::query_as::<_, MessageRecord>(AssertSqlSafe(sql.as_str()))
            .bind(mailbox_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список всех писем папки", err))
    }

    /// Пакетно ставит флаги письмам одной транзакцией.
    pub async fn update_flags_bulk(&self, updates: &[(i64, i64)]) -> CoreResult<usize> {
        if updates.is_empty() {
            return Ok(0);
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("транзакция флагов", err))?;
        let mut changed = 0usize;
        for (message_id, flags) in updates {
            let result = sqlx::query("UPDATE messages SET flags = ?2 WHERE id = ?1")
                .bind(message_id)
                .bind(flags)
                .execute(&mut *tx)
                .await
                .map_err(|err| map_db_error("обновление флагов письма", err))?;
            changed += result.rows_affected() as usize;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("фиксация флагов", err))?;
        Ok(changed)
    }
}
