//! Репозиторий папок/меток. Курсоры IMAP и счётчики — на папку.

use sqlx::{AssertSqlSafe, FromRow, SqlitePool};

use crate::adapters::sqlite::map_db_error;
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct MailboxRecord {
    pub id: i64,
    pub account_id: String,
    pub remote_key: String,
    pub name: String,
    pub role: String,
    pub delimiter: Option<String>,
    pub uid_validity: Option<i64>,
    pub uid_next: Option<i64>,
    pub last_uid: Option<i64>,
    pub modseq: Option<i64>,
    pub flags_synced_modseq: Option<i64>,
    pub last_sync_at: Option<i64>,
    pub total_count: i64,
    pub unread_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMailbox {
    pub account_id: String,
    pub remote_key: String,
    pub name: String,
    pub role: String,
    pub delimiter: Option<String>,
    pub uid_validity: Option<i64>,
    pub uid_next: Option<i64>,
    pub last_uid: Option<i64>,
    pub modseq: Option<i64>,
    pub flags_synced_modseq: Option<i64>,
    pub last_sync_at: Option<i64>,
    pub total_count: i64,
    pub unread_count: i64,
}

#[derive(Debug, Clone)]
pub struct MailboxRepo {
    pool: SqlitePool,
}

const MAILBOX_COLUMNS: &str = "id, account_id, remote_key, name, role, delimiter, uid_validity, \
    uid_next, last_uid, modseq, flags_synced_modseq, last_sync_at, total_count, unread_count";

impl MailboxRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, mailbox: &NewMailbox) -> CoreResult<MailboxRecord> {
        let result = sqlx::query(
            "INSERT INTO mailboxes(account_id, remote_key, name, role, delimiter, uid_validity, \
             uid_next, last_uid, modseq, flags_synced_modseq, last_sync_at, total_count, unread_count) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )
        .bind(&mailbox.account_id)
        .bind(&mailbox.remote_key)
        .bind(&mailbox.name)
        .bind(&mailbox.role)
        .bind(&mailbox.delimiter)
        .bind(mailbox.uid_validity)
        .bind(mailbox.uid_next)
        .bind(mailbox.last_uid)
        .bind(mailbox.modseq)
        .bind(mailbox.flags_synced_modseq)
        .bind(mailbox.last_sync_at)
        .bind(mailbox.total_count)
        .bind(mailbox.unread_count)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("создание папки", err))?;

        self.get(result.last_insert_rowid())
            .await?
            .ok_or_else(|| CoreError::Integrity("папка не найдена после вставки".into()))
    }

    /// Идемпотентная запись папки: повторная проверка аккаунта обновляет
    /// существующую папку по (account_id, remote_key), а не создаёт дубликат.
    pub async fn upsert(&self, mailbox: &NewMailbox) -> CoreResult<MailboxRecord> {
        sqlx::query(
            "INSERT INTO mailboxes(account_id, remote_key, name, role, delimiter, uid_validity, \
             uid_next, last_uid, modseq, flags_synced_modseq, last_sync_at, total_count, unread_count) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
             ON CONFLICT(account_id, remote_key) DO UPDATE SET \
             name = excluded.name, role = excluded.role, delimiter = excluded.delimiter",
        )
        .bind(&mailbox.account_id)
        .bind(&mailbox.remote_key)
        .bind(&mailbox.name)
        .bind(&mailbox.role)
        .bind(&mailbox.delimiter)
        .bind(mailbox.uid_validity)
        .bind(mailbox.uid_next)
        .bind(mailbox.last_uid)
        .bind(mailbox.modseq)
        .bind(mailbox.flags_synced_modseq)
        .bind(mailbox.last_sync_at)
        .bind(mailbox.total_count)
        .bind(mailbox.unread_count)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление папки", err))?;

        self.find_by_remote_key(&mailbox.account_id, &mailbox.remote_key)
            .await?
            .ok_or_else(|| CoreError::Integrity("папка не найдена после обновления".into()))
    }

    pub async fn get(&self, id: i64) -> CoreResult<Option<MailboxRecord>> {
        let sql = format!("SELECT {MAILBOX_COLUMNS} FROM mailboxes WHERE id = ?1");
        sqlx::query_as::<_, MailboxRecord>(AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("чтение папки", err))
    }

    pub async fn list_by_account(&self, account_id: &str) -> CoreResult<Vec<MailboxRecord>> {
        let sql =
            format!("SELECT {MAILBOX_COLUMNS} FROM mailboxes WHERE account_id = ?1 ORDER BY id");
        sqlx::query_as::<_, MailboxRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| map_db_error("список папок", err))
    }

    pub async fn find_by_remote_key(
        &self,
        account_id: &str,
        remote_key: &str,
    ) -> CoreResult<Option<MailboxRecord>> {
        let sql = format!(
            "SELECT {MAILBOX_COLUMNS} FROM mailboxes WHERE account_id = ?1 AND remote_key = ?2"
        );
        sqlx::query_as::<_, MailboxRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(remote_key)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск папки по ключу", err))
    }

    pub async fn find_by_role(
        &self,
        account_id: &str,
        role: &str,
    ) -> CoreResult<Option<MailboxRecord>> {
        let sql = format!(
            "SELECT {MAILBOX_COLUMNS} FROM mailboxes WHERE account_id = ?1 AND role = ?2 \
             ORDER BY id LIMIT 1"
        );
        sqlx::query_as::<_, MailboxRecord>(AssertSqlSafe(sql.as_str()))
            .bind(account_id)
            .bind(role)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("поиск папки по роли", err))
    }

    pub async fn update(&self, mailbox: &MailboxRecord) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE mailboxes SET account_id = ?2, remote_key = ?3, name = ?4, role = ?5, \
             delimiter = ?6, uid_validity = ?7, uid_next = ?8, last_uid = ?9, modseq = ?10, \
             flags_synced_modseq = ?11, last_sync_at = ?12, total_count = ?13, \
             unread_count = ?14 WHERE id = ?1",
        )
        .bind(mailbox.id)
        .bind(&mailbox.account_id)
        .bind(&mailbox.remote_key)
        .bind(&mailbox.name)
        .bind(&mailbox.role)
        .bind(&mailbox.delimiter)
        .bind(mailbox.uid_validity)
        .bind(mailbox.uid_next)
        .bind(mailbox.last_uid)
        .bind(mailbox.modseq)
        .bind(mailbox.flags_synced_modseq)
        .bind(mailbox.last_sync_at)
        .bind(mailbox.total_count)
        .bind(mailbox.unread_count)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление папки", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn update_counts(
        &self,
        mailbox_id: i64,
        total_count: i64,
        unread_count: i64,
    ) -> CoreResult<bool> {
        let result =
            sqlx::query("UPDATE mailboxes SET total_count = ?2, unread_count = ?3 WHERE id = ?1")
                .bind(mailbox_id)
                .bind(total_count)
                .bind(unread_count)
                .execute(&self.pool)
                .await
                .map_err(|err| map_db_error("обновление счётчиков папки", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Отмечает завершённый обход Gmail-метки, не затрагивая IMAP-курсоры.
    pub async fn mark_gmail_list_synced(&self, mailbox_id: i64, at: i64) -> CoreResult<()> {
        sqlx::query("UPDATE mailboxes SET last_sync_at = ?2 WHERE id = ?1")
            .bind(mailbox_id)
            .bind(at)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("фиксация обхода метки Gmail", err))?;
        Ok(())
    }

    /// Обновляет IMAP-курсоры папки (Gmail-метки их не используют).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_sync_state(
        &self,
        mailbox_id: i64,
        uid_validity: Option<i64>,
        uid_next: Option<i64>,
        last_uid: Option<i64>,
        modseq: Option<i64>,
        flags_synced_modseq: Option<i64>,
        last_sync_at: Option<i64>,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE mailboxes SET uid_validity = ?2, uid_next = ?3, last_uid = ?4, modseq = ?5, \
             flags_synced_modseq = ?6, last_sync_at = ?7 WHERE id = ?1",
        )
        .bind(mailbox_id)
        .bind(uid_validity)
        .bind(uid_next)
        .bind(last_uid)
        .bind(modseq)
        .bind(flags_synced_modseq)
        .bind(last_sync_at)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("обновление курсоров папки", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Одним UPDATE фиксирует курсор папки и пересчитанные счётчики после синхронизации.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_sync(
        &self,
        mailbox_id: i64,
        uid_validity: Option<i64>,
        uid_next: Option<i64>,
        last_uid: Option<i64>,
        last_sync_at: Option<i64>,
        total_count: i64,
        unread_count: i64,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE mailboxes SET uid_validity = ?2, uid_next = ?3, last_uid = ?4, \
             last_sync_at = ?5, total_count = ?6, unread_count = ?7 WHERE id = ?1",
        )
        .bind(mailbox_id)
        .bind(uid_validity)
        .bind(uid_next)
        .bind(last_uid)
        .bind(last_sync_at)
        .bind(total_count)
        .bind(unread_count)
        .execute(&self.pool)
        .await
        .map_err(|err| map_db_error("фиксация курсора папки", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn set_uid_validity_only(
        &self,
        mailbox_id: i64,
        uid_validity: Option<i64>,
    ) -> CoreResult<bool> {
        let result = sqlx::query("UPDATE mailboxes SET uid_validity = ?2 WHERE id = ?1")
            .bind(mailbox_id)
            .bind(uid_validity)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("обновление UIDVALIDITY папки", err))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn delete(&self, id: i64) -> CoreResult<bool> {
        let result = sqlx::query("DELETE FROM mailboxes WHERE id = ?1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("удаление папки", err))?;
        Ok(result.rows_affected() > 0)
    }
}
