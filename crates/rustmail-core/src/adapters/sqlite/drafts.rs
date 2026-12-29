//! Репозиторий черновиков: локальная SQLite — источник доступности черновиков.

use async_trait::async_trait;
use sqlx::{Row, SqlitePool};

use crate::domain::draft::{
    now_ts, BodyFormat, Draft, DraftAttachment, DraftContent, DraftSendState,
};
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
        send_state: DraftSendState::parse(
            &row.try_get::<String, _>("send_state")
                .unwrap_or_else(|_| "active".into()),
        ),
        content_revision: row.try_get("content_revision").unwrap_or_default(),
        copy_operation_id: row.try_get("copy_operation_id").unwrap_or_default(),
        copy_fingerprint: row.try_get("copy_fingerprint").unwrap_or_default(),
        pending_operation_id: row.try_get("pending_operation_id").unwrap_or_default(),
        pending_fingerprint: row.try_get("pending_fingerprint").unwrap_or_default(),
        append_phase: row
            .try_get("append_phase")
            .unwrap_or_else(|_| "none".into()),
        recovery_required: row
            .try_get::<i64, _>("recovery_required")
            .unwrap_or_default()
            != 0,
        recovery_checked: row
            .try_get::<i64, _>("recovery_checked")
            .unwrap_or_default()
            != 0,
        delete_confirmed: row
            .try_get::<i64, _>("delete_confirmed")
            .unwrap_or_default()
            != 0,
        delete_attempting: row
            .try_get::<i64, _>("delete_attempting")
            .unwrap_or_default()
            != 0,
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
    /// Persist the possibility of an APPEND before making the network call.
    /// A retry must search for this copy rather than blindly APPEND again.
    async fn mark_append_started(&self, id: &str, remote_key: &str) -> CoreResult<()>;
    async fn prepare_append(
        &self,
        id: &str,
        operation_id: &str,
        fingerprint: &str,
    ) -> CoreResult<()>;
    async fn require_recovery(&self, id: &str) -> CoreResult<()>;
    async fn mark_delete_confirmed(&self, id: &str) -> CoreResult<()>;
    async fn mark_interrupted(&self) -> CoreResult<()>;
    async fn claim_recovery_check(&self, id: &str) -> CoreResult<bool>;
    async fn claim_delete_retry(&self, id: &str) -> CoreResult<bool>;
    async fn release_delete_retry(&self, id: &str) -> CoreResult<()>;
    async fn resolve_recovery_manually(
        &self,
        id: &str,
        operation_id: Option<&str>,
    ) -> CoreResult<bool>;
    async fn release_unstarted_sync(&self, id: &str) -> CoreResult<bool>;
    async fn complete_append(
        &self,
        id: &str,
        marker: (&str, &str),
        remote_uid: i64,
        uid_validity: i64,
        remote_key: &str,
        recovering: bool,
    ) -> CoreResult<bool>;
    async fn set_sync_error(&self, id: &str, error: Option<&str>) -> CoreResult<()>;
    /// Atomic state transition; false means another operation already claimed the draft.
    async fn transition_send_state(
        &self,
        id: &str,
        from: DraftSendState,
        to: DraftSendState,
    ) -> CoreResult<bool>;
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
        let result = sqlx::query(
            "INSERT INTO drafts (id, account_id, message_id, to_addr, cc_addr, bcc_addr,
                subject, body, body_html, body_format, in_reply_to, references_header,
                remote_uid, remote_uid_validity,
                remote_key, last_sync_at, sync_error, send_state, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                account_id = excluded.account_id,
                message_id = excluded.message_id,
                to_addr = excluded.to_addr, cc_addr = excluded.cc_addr,
                bcc_addr = excluded.bcc_addr, subject = excluded.subject,
                body = excluded.body, body_html = excluded.body_html,
                body_format = excluded.body_format,
                in_reply_to = excluded.in_reply_to,
                references_header = excluded.references_header,
                updated_at = excluded.updated_at,
                content_revision = drafts.content_revision + 1
              WHERE drafts.send_state = 'active' AND drafts.content_revision = ?",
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
        .bind(draft.send_state.as_str())
        .bind(draft.created_at)
        .bind(draft.updated_at)
        .bind(draft.content_revision)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось сохранить черновик", err))?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Invalid(
                "отправленный черновик нельзя изменить или отправить повторно".into(),
            ));
        }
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
                 references_header = ?, updated_at = ?, content_revision = content_revision + 1
             WHERE id = ? AND send_state = 'active'",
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
        let result = sqlx::query(
            "UPDATE drafts SET remote_uid = ?, remote_uid_validity = ?, remote_key = ?,
             last_sync_at = ?, sync_error = NULL,
             copy_operation_id = pending_operation_id,
             copy_fingerprint = pending_fingerprint,
             pending_operation_id = NULL, pending_fingerprint = NULL,
             append_phase = 'none', recovery_required = 0
             WHERE id = ? AND send_state IN ('active', 'syncing')",
        )
        .bind(remote_uid)
        .bind(remote_uid_validity)
        .bind(remote_key)
        .bind(now_ts())
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось отметить синхронизацию черновика", err))?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Invalid(
                "синхронизация черновика остановлена после начала отправки".into(),
            ));
        }
        Ok(())
    }

    async fn transition_send_state(
        &self,
        id: &str,
        from: DraftSendState,
        to: DraftSendState,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET send_state = ?, updated_at = ?,
             content_revision = content_revision + CASE WHEN ? = 'active' AND ? IN ('syncing', 'deleting', 'sending') THEN 1 ELSE 0 END,
             delete_attempting = CASE WHEN ? = 'deleting' THEN 1 ELSE 0 END
             WHERE id = ? AND send_state = ?",
        )
        .bind(to.as_str())
        .bind(now_ts())
        .bind(from.as_str())
        .bind(to.as_str())
        .bind(to.as_str())
        .bind(id)
        .bind(from.as_str())
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось сохранить состояние отправки черновика", err))?;
        Ok(result.rows_affected() == 1)
    }

    async fn mark_append_started(&self, id: &str, remote_key: &str) -> CoreResult<()> {
        let result = sqlx::query(
            "UPDATE drafts SET remote_uid = NULL, remote_uid_validity = NULL, \
              remote_key = ?, append_phase = 'append_started', sync_error = ?
              WHERE id = ? AND send_state = 'syncing' AND pending_operation_id IS NOT NULL",
        )
        .bind(remote_key)
        .bind("результат сохранения серверного черновика требует проверки")
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось подготовить серверный черновик", err))?;
        if result.rows_affected() != 1 {
            return Err(CoreError::Invalid("черновик уже отправляется".into()));
        }
        Ok(())
    }

    async fn prepare_append(
        &self,
        id: &str,
        operation_id: &str,
        fingerprint: &str,
    ) -> CoreResult<()> {
        let result = sqlx::query("UPDATE drafts SET pending_operation_id = ?, pending_fingerprint = ?, \
            append_phase = 'preparing', recovery_required = 0 WHERE id = ? AND send_state = 'syncing' \
            AND pending_operation_id IS NULL")
            .bind(operation_id).bind(fingerprint).bind(id).execute(self).await
            .map_err(|err| map_db_error("не удалось зафиксировать операцию APPEND", err))?;
        if result.rows_affected() != 1 {
            return Err(CoreError::Invalid("операция черновика уже изменена".into()));
        }
        Ok(())
    }

    async fn require_recovery(&self, id: &str) -> CoreResult<()> {
        sqlx::query(
            "UPDATE drafts SET recovery_required = 1 WHERE id = ? AND send_state = 'syncing'",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось зафиксировать ожидание восстановления", err))?;
        Ok(())
    }

    async fn mark_delete_confirmed(&self, id: &str) -> CoreResult<()> {
        let result = sqlx::query(
            "UPDATE drafts SET delete_confirmed = 1 WHERE id = ? AND send_state = 'deleting'",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось подтвердить очистку черновика", err))?;
        if result.rows_affected() != 1 {
            return Err(CoreError::Invalid(
                "очистка черновика уже изменилась".into(),
            ));
        }
        Ok(())
    }

    async fn mark_interrupted(&self) -> CoreResult<()> {
        sqlx::query("UPDATE drafts SET recovery_required = 1, recovery_checked = 0 WHERE send_state = 'syncing'
            AND account_id IN (SELECT id FROM accounts WHERE kind = 'imap')")
            .execute(self).await
            .map_err(|err| map_db_error("не удалось пометить прерванные черновики", err))?;
        sqlx::query(
            "UPDATE drafts SET delete_attempting = 0 WHERE send_state = 'deleting'
            AND account_id IN (SELECT id FROM accounts WHERE kind = 'imap')",
        )
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось подготовить очистку черновиков", err))?;
        Ok(())
    }

    async fn claim_recovery_check(&self, id: &str) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET recovery_checked = 1 WHERE id = ?
            AND send_state = 'syncing' AND recovery_required = 1 AND recovery_checked = 0",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось начать проверку черновика", err))?;
        Ok(result.rows_affected() == 1)
    }

    async fn claim_delete_retry(&self, id: &str) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET delete_attempting = 1 WHERE id = ?
            AND send_state = 'deleting' AND delete_attempting = 0",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось начать очистку черновика", err))?;
        Ok(result.rows_affected() == 1)
    }

    async fn release_delete_retry(&self, id: &str) -> CoreResult<()> {
        sqlx::query(
            "UPDATE drafts SET delete_attempting = 0 WHERE id = ? AND send_state = 'deleting'",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось завершить попытку очистки", err))?;
        Ok(())
    }

    async fn resolve_recovery_manually(
        &self,
        id: &str,
        operation_id: Option<&str>,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET send_state = 'active', recovery_required = 0,
            recovery_checked = 0, pending_operation_id = NULL, pending_fingerprint = NULL,
            copy_operation_id = NULL, copy_fingerprint = NULL, append_phase = 'none',
            remote_uid = NULL, remote_uid_validity = NULL, remote_key = NULL,
            sync_error = NULL, content_revision = content_revision + 1
            WHERE id = ? AND send_state = 'syncing' AND recovery_required = 1
            AND pending_operation_id IS ?",
        )
        .bind(id)
        .bind(operation_id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось разрешить прерванный APPEND", err))?;
        Ok(result.rows_affected() == 1)
    }

    async fn release_unstarted_sync(&self, id: &str) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET send_state = 'active', recovery_required = 0,
            recovery_checked = 0, sync_error = NULL WHERE id = ? AND send_state = 'syncing'
            AND append_phase = 'none' AND remote_key IS NULL AND pending_operation_id IS NULL
            AND recovery_required = 1",
        )
        .bind(id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось восстановить незапущенную синхронизацию", err))?;
        Ok(result.rows_affected() == 1)
    }

    async fn complete_append(
        &self,
        id: &str,
        marker: (&str, &str),
        remote_uid: i64,
        uid_validity: i64,
        remote_key: &str,
        recovering: bool,
    ) -> CoreResult<bool> {
        let result = sqlx::query(
            "UPDATE drafts SET remote_uid = ?, remote_uid_validity = ?, remote_key = ?,
            copy_operation_id = pending_operation_id, copy_fingerprint = pending_fingerprint,
            pending_operation_id = NULL, pending_fingerprint = NULL, append_phase = 'none',
            recovery_required = 0, send_state = 'active', last_sync_at = ?, sync_error = NULL
            WHERE id = ? AND send_state = 'syncing' AND append_phase = 'append_started'
            AND pending_operation_id = ? AND pending_fingerprint = ? AND recovery_required = ?",
        )
        .bind(remote_uid)
        .bind(uid_validity)
        .bind(remote_key)
        .bind(now_ts())
        .bind(id)
        .bind(marker.0)
        .bind(marker.1)
        .bind(i64::from(recovering))
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось завершить операцию APPEND", err))?;
        Ok(result.rows_affected() == 1)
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
             SELECT ?, ?, ?, ?, ?, ? WHERE EXISTS \
                 (SELECT 1 FROM drafts WHERE id = ? AND send_state = 'active') \
             ON CONFLICT(draft_id, blob_sha256, file_name) DO NOTHING",
        )
        .bind(&attachment.draft_id)
        .bind(&attachment.blob_sha256)
        .bind(&attachment.file_name)
        .bind(&attachment.mime_type)
        .bind(attachment.size)
        .bind(attachment.created_at)
        .bind(&attachment.draft_id)
        .execute(self)
        .await
        .map_err(|err| map_db_error("не удалось добавить вложение черновика", err))?;
        if result.rows_affected() == 0 {
            let state = self.get(&attachment.draft_id).await?;
            if state
                .as_ref()
                .is_none_or(|draft| draft.send_state != DraftSendState::Active)
            {
                return Err(CoreError::Invalid("черновик уже отправляется".into()));
            }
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
        let result = sqlx::query("DELETE FROM draft_attachments WHERE id = ? AND draft_id = ? AND EXISTS (SELECT 1 FROM drafts WHERE id = ? AND send_state = 'active')")
            .bind(attachment_id)
            .bind(draft_id)
            .bind(draft_id)
            .execute(self)
            .await
            .map_err(|err| map_db_error("не удалось удалить вложение черновика", err))?;
        Ok(result.rows_affected() > 0)
    }
}
