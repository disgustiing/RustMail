//! Репозиторий черновиков: локальная SQLite — источник доступности черновиков.

use async_trait::async_trait;
use sqlx::{Row, SqlitePool};

use crate::domain::draft::{now_ts, BodyFormat, Draft, DraftAttachment, DraftContent};
use crate::domain::message::Address;
use crate::error::{CoreError, CoreResult};

use super::map_db_error;

fn addresses_from_json(raw: &str) -> Vec<Address> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn addresses_to_json(list: &[Address]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

fn addresses_raw_list(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn message_ids_to_json(list: &[String]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

fn draft_from_row(row: sqlx::sqlite::SqliteRow) -> Draft {
    let body_format: String = row.try_get("body_format").unwrap_or_else(|_| "text".into());
    Draft {
        id: row.try_get("id").unwrap_or_default(),
        account_id: row.try_get("account_id").unwrap_or_default(),
        message_id: row.try_get("message_id").unwrap_or_default(),
        to: row
            .try_get::<String, _>("to_addr")
            .map(|raw| addresses_from_json(&raw))
            .unwrap_or_default(),
        cc: row
            .try_get::<String, _>("cc_addr")
            .map(|raw| addresses_from_json(&raw))
            .unwrap_or_default(),
        bcc: row
            .try_get::<String, _>("bcc_addr")
            .map(|raw| addresses_from_json(&raw))
            .unwrap_or_default(),
        subject: row.try_get("subject").unwrap_or_default(),
        body: row.try_get("body").unwrap_or_default(),
        body_html: row.try_get("body_html").unwrap_or_default(),
        body_format: BodyFormat::parse(&body_format),
        in_reply_to: row
            .try_get::<Option<String>, _>("in_reply_to")
            .unwrap_or_default()
            .filter(|value| crate::domain::draft::normalize_message_id(value).is_some()),
        references: row
            .try_get::<String, _>("references_header")
            .map(|raw| crate::domain::draft::normalize_references(&addresses_raw_list(&raw)))
            .unwrap_or_default(),
        remote_uid: row.try_get("remote_uid").unwrap_or_default(),
        remote_uid_validity: row.try_get("remote_uid_validity").unwrap_or_default(),
        remote_key: row.try_get("remote_key").unwrap_or_default(),
        last_sync_at: row.try_get("last_sync_at").unwrap_or_default(),
        sync_error: row.try_get("sync_error").unwrap_or_default(),
        created_at: row.try_get("created_at").unwrap_or_default(),
        updated_at: row.try_get("updated_at").unwrap_or_default(),
    }
}

#[async_trait]
pub trait DraftRepo: Send + Sync {
    /// Создаёт или обновляет черновик целиком (атомарный upsert: гонки
    /// параллельных сохранений не создают дублей).
    async fn upsert(&self, draft: &Draft) -> CoreResult<()>;
    async fn get(&self, id: &str) -> CoreResult<Option<Draft>>;
    async fn list_by_account(&self, account_id: &str) -> CoreResult<Vec<Draft>>;
    async fn delete(&self, id: &str) -> CoreResult<()>;
    /// Обновляет содержимое, сохраняя ID и серверные метаданные.
    async fn update_content(&self, id: &str, content: &DraftContent) -> CoreResult<()>;
    async fn mark_synced(
        &self,
        id: &str,
        remote_uid: Option<i64>,
        remote_uid_validity: Option<i64>,
        remote_key: &str,
    ) -> CoreResult<()>;
    async fn set_sync_error(&self, id: &str, error: Option<&str>) -> CoreResult<()>;
    /// Вложения черновика, упорядоченные по времени добавления.
    async fn list_attachments(&self, draft_id: &str) -> CoreResult<Vec<DraftAttachment>>;
    /// Добавляет вложение; при дубликате (тот же блоб и имя) возвращает
    /// существующую строку, ничего не записывая.
    async fn insert_attachment(&self, attachment: DraftAttachment) -> CoreResult<DraftAttachment>;
    /// Удаляет вложение. Возвращает признак того, что строка существовала.
    async fn delete_attachment(&self, draft_id: &str, attachment_id: i64) -> CoreResult<bool>;
}

#[async_trait]
impl DraftRepo for SqlitePool {
    async fn upsert(&self, draft: &Draft) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO drafts (id, account_id, message_id, to_addr, cc_addr, bcc_addr,
                subject, body, body_html, body_format, in_reply_to, references_header,
                remote_uid, remote_uid_validity,
                remote_key, last_sync_at, sync_error, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                account_id = excluded.account_id,
                message_id = excluded.message_id,
                to_addr = excluded.to_addr, cc_addr = excluded.cc_addr,
                bcc_addr = excluded.bcc_addr, subject = excluded.subject,
                body = excluded.body, body_html = excluded.body_html,
                body_format = excluded.body_format,
                in_reply_to = excluded.in_reply_to,
                references_header = excluded.references_header,
                updated_at = excluded.updated_at",
        )
        .bind(&draft.id)
        .bind(&draft.account_id)
        .bind(&draft.message_id)
        .bind(addresses_to_json(&draft.to))
        .bind(addresses_to_json(&draft.cc))
        .bind(addresses_to_json(&draft.bcc))
        .bind(&draft.subject)
        .bind(&draft.body)
        .bind(&draft.body_html)
        .bind(draft.body_format.as_str())
        .bind(&draft.in_reply_to)
        .bind(message_ids_to_json(&draft.references))
        .bind(draft.remote_uid)
        .bind(draft.remote_uid_validity)
        .bind(&draft.remote_key)
        .bind(draft.last_sync_at)
        .bind(&draft.sync_error)
        .bind(draft.created_at)
        .bind(draft.updated_at)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось сохранить черновик", err))?;
        Ok(())
    }

    async fn get(&self, id: &str) -> CoreResult<Option<Draft>> {
        let row = sqlx::query("SELECT * FROM drafts WHERE id = ?")
            .bind(id)
            .fetch_optional(self)
            .await
            .map_err(|err| map_db_error("не удалось получить черновик", err))?;
        Ok(row.map(draft_from_row))
    }

    async fn list_by_account(&self, account_id: &str) -> CoreResult<Vec<Draft>> {
        let rows =
            sqlx::query("SELECT * FROM drafts WHERE account_id = ? ORDER BY updated_at DESC")
                .bind(account_id)
                .fetch_all(self)
                .await
                .map_err(|err| map_db_error("не удалось получить список черновиков", err))?;
        Ok(rows.into_iter().map(draft_from_row).collect())
    }

    async fn delete(&self, id: &str) -> CoreResult<()> {
        let result = sqlx::query("DELETE FROM drafts WHERE id = ?")
            .bind(id)
            .execute(self)
            .await
            .map_err(|err| map_db_error("не удалось удалить черновик", err))?;
        if result.rows_affected() == 0 {
            return Err(CoreError::NotFound("черновик не найден".into()));
        }
        Ok(())
    }

    async fn update_content(&self, id: &str, content: &DraftContent) -> CoreResult<()> {
        let result = sqlx::query(
            "UPDATE drafts SET to_addr = ?, cc_addr = ?, bcc_addr = ?, subject = ?,
                body = ?, body_html = ?, body_format = ?, in_reply_to = ?,
                references_header = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(addresses_to_json(&content.to))
        .bind(addresses_to_json(&content.cc))
        .bind(addresses_to_json(&content.bcc))
        .bind(&content.subject)
        .bind(&content.body)
        .bind(&content.body_html)
        .bind(content.body_format.as_str())
        .bind(&content.in_reply_to)
        .bind(message_ids_to_json(&content.references))
        .bind(now_ts())
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось обновить черновик", err))?;
        if result.rows_affected() == 0 {
            return Err(CoreError::NotFound("черновик не найден".into()));
        }
        Ok(())
    }

    async fn mark_synced(
        &self,
        id: &str,
        remote_uid: Option<i64>,
        remote_uid_validity: Option<i64>,
        remote_key: &str,
    ) -> CoreResult<()> {
        sqlx::query(
            "UPDATE drafts SET remote_uid = ?, remote_uid_validity = ?, remote_key = ?,
                last_sync_at = ?, sync_error = NULL WHERE id = ?",
        )
        .bind(remote_uid)
        .bind(remote_uid_validity)
        .bind(remote_key)
        .bind(now_ts())
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось отметить синхронизацию черновика", err))?;
        Ok(())
    }

    async fn set_sync_error(&self, id: &str, error: Option<&str>) -> CoreResult<()> {
        sqlx::query("UPDATE drafts SET sync_error = ? WHERE id = ?")
            .bind(error)
            .bind(id)
            .execute(self)
            .await
            .map_err(|err| {
                map_db_error("не удалось записать ошибку синхронизации черновика", err)
            })?;
        Ok(())
    }

    async fn list_attachments(&self, draft_id: &str) -> CoreResult<Vec<DraftAttachment>> {
        sqlx::query_as::<_, DraftAttachment>(
            "SELECT id, draft_id, blob_sha256, file_name, mime_type, size, created_at \
             FROM draft_attachments WHERE draft_id = ? ORDER BY id",
        )
        .bind(draft_id)
        .fetch_all(self)
        .await
        .map_err(|err| map_db_error("не удалось получить вложения черновика", err))
    }

    async fn insert_attachment(&self, attachment: DraftAttachment) -> CoreResult<DraftAttachment> {
        let result = sqlx::query(
            "INSERT INTO draft_attachments \
                 (draft_id, blob_sha256, file_name, mime_type, size, created_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(draft_id, blob_sha256, file_name) DO NOTHING",
        )
        .bind(&attachment.draft_id)
        .bind(&attachment.blob_sha256)
        .bind(&attachment.file_name)
        .bind(&attachment.mime_type)
        .bind(attachment.size)
        .bind(attachment.created_at)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось добавить вложение черновика", err))?;
        if result.rows_affected() == 0 {
            // Дубликат: возвращаем уже существующую строку.
            let mut found = self.list_attachments(&attachment.draft_id).await?;
            found.retain(|a| {
                a.blob_sha256 == attachment.blob_sha256 && a.file_name == attachment.file_name
            });
            return found
                .into_iter()
                .next()
                .ok_or_else(|| CoreError::Integrity("вложение не найдено после вставки".into()));
        }
        Ok(DraftAttachment {
            id: result.last_insert_rowid() as i64,
            ..attachment
        })
    }

    async fn delete_attachment(&self, draft_id: &str, attachment_id: i64) -> CoreResult<bool> {
        let result = sqlx::query("DELETE FROM draft_attachments WHERE id = ? AND draft_id = ?")
            .bind(attachment_id)
            .bind(draft_id)
            .execute(self)
            .await
            .map_err(|err| map_db_error("не удалось удалить вложение черновика", err))?;
        Ok(result.rows_affected() > 0)
    }
}
