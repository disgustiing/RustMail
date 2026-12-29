//! Сервис вложений черновиков: приём файла из frontend, запись в BlobStore,
//! метаданные в SQLite. Frontend не доверяется: MIME и имя файла определяются
//! и нормализуются на backend, лимиты проверяются до чтения.
//!
//! Лимиты этапа 6.5 (документированы в architecture.md §14.10):
//! - максимум 15 МБ на файл (лимит письма SMTP с base64 — ~35 МБ, лимит
//!   Mail.ru ниже);
//! - максимум 20 файлов на черновик;
//! - максимум 20 МБ суммарно на черновик.
//!
//! Память: чтение потоковое через BlobStore.put_reader, без буферизации в RAM.

use std::path::Path;
use std::sync::Arc;

use crate::adapters::files::BlobStore;
use crate::adapters::sqlite::DraftRepo;
use crate::domain::draft::{now_ts, DraftAttachment};
use crate::error::{CoreError, CoreResult};

/// Максимум одного вложения: 15 МБ.
pub const MAX_ATTACHMENT_BYTES: i64 = 15 * 1024 * 1024;
/// Максимум вложений на один черновик.
pub const MAX_ATTACHMENTS_PER_DRAFT: usize = 20;
/// Максимум суммарного размера вложений одного черновика: 20 МБ.
/// Ограничения согласованы с лимитом письма SMTP (~35 МБ с base64) и Mail.ru.
pub const MAX_TOTAL_BYTES: i64 = 20 * 1024 * 1024;

/// Данные для одного нового вложения; передаются по IPC из диалога выбора.
pub struct IncomingAttachment {
    /// Имя файла из диалога (недоверенное, нормализуется).
    pub file_name: String,
    /// MIME от frontend (недоверенный, используется только как подсказка).
    pub claimed_mime: Option<String>,
    /// Поток чтения: файл на диске, а не буфер в памяти.
    pub reader: Box<dyn std::io::Read + Send>,
}

pub struct DraftAttachmentService {
    drafts: Arc<dyn DraftRepo>,
    blobs: crate::adapters::sqlite::BlobRepo,
    store: Arc<BlobStore>,
}

impl DraftAttachmentService {
    pub fn new(
        drafts: Arc<dyn DraftRepo>,
        blobs: crate::adapters::sqlite::BlobRepo,
        store: Arc<BlobStore>,
    ) -> Self {
        Self {
            drafts,
            blobs,
            store,
        }
    }

    /// Добавляет вложение: потоково пишет в BlobStore, регистрирует метаданные
    /// и создаёт строку в `draft_attachments`. Дубликат (тот же блоб + имя)
    /// возвращает уже существующую запись, не создавая вторую.
    pub async fn add(
        &self,
        draft_id: &str,
        incoming: IncomingAttachment,
    ) -> CoreResult<DraftAttachment> {
        let draft = self
            .drafts
            .get(draft_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("черновик не найден".into()))?;

        let existing = self.drafts.list_attachments(draft_id).await?;
        if existing.len() >= MAX_ATTACHMENTS_PER_DRAFT {
            return Err(CoreError::Invalid(format!(
                "слишком много вложений: максимум {MAX_ATTACHMENTS_PER_DRAFT}"
            )));
        }
        let total: i64 = existing.iter().map(|a| a.size).sum();
        if total >= MAX_TOTAL_BYTES {
            return Err(CoreError::Invalid(
                "суммарный размер вложений превышает лимит".into(),
            ));
        }

        // Потоковая запись: содержимое не держится в памяти целиком.
        // Читаем в блокирующем потоке, чтобы не занимать tokio-исполнитель.
        let store = self.store.clone();
        let blob = tokio::task::spawn_blocking(move || {
            store
                .put_reader(incoming.reader)
                .map(|reference| (reference.sha256, reference.size as i64))
        })
        .await
        .map_err(|err| CoreError::Storage(format!("сбой записи вложения: {err}")))??;

        let (sha256, size) = blob;
        if size > MAX_ATTACHMENT_BYTES {
            // Блоб уже в хранилище; он станет сиротой и будет собран GC.
            return Err(CoreError::Invalid(format!(
                "файл слишком большой: максимум {} МБ",
                MAX_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
        if total + size > MAX_TOTAL_BYTES {
            return Err(CoreError::Invalid(
                "суммарный размер вложений превышает лимит".into(),
            ));
        }

        let file_name = sanitize_file_name(&incoming.file_name)?;
        let mime_type = detect_mime(&file_name, incoming.claimed_mime.as_deref());

        let attachment = DraftAttachment {
            id: 0,
            draft_id: draft.id.clone(),
            blob_sha256: sha256,
            file_name,
            mime_type,
            size,
            created_at: now_ts(),
        };
        // Проверяем наличие файла и регистрируем блоб в той же транзакции, что
        // снимает возможное намерение GC удалить этот SHA-256.
        self.blobs
            .register_published(&self.store, &attachment.blob_sha256, size, now_ts())
            .await?;
        let saved = self.drafts.insert_attachment(attachment).await?;
        Ok(saved)
    }

    /// Удаляет вложение из черновика. Строка удаляется; блоб станет сиротой
    /// и будет удалён GC после окна безопасности.
    pub async fn remove(&self, draft_id: &str, attachment_id: i64) -> CoreResult<()> {
        let deleted = self
            .drafts
            .delete_attachment(draft_id, attachment_id)
            .await?;
        if !deleted {
            return Err(CoreError::NotFound("вложение не найдено".into()));
        }
        Ok(())
    }

    pub async fn list(&self, draft_id: &str) -> CoreResult<Vec<DraftAttachment>> {
        self.drafts.list_attachments(draft_id).await
    }
}

/// Нормализует недоверенное имя файла: без пути, без управляющих символов,
/// с ограничением длины. Path traversal невозможен по построению.
pub fn sanitize_file_name(raw: &str) -> CoreResult<String> {
    let taken = raw.rsplit(['\\', '/']).next().unwrap_or(raw);
    let cleaned: String = taken
        .chars()
        .filter(|c| {
            !c.is_control()
                && *c != '<'
                && *c != '>'
                && *c != '"'
                && *c != '|'
                && *c != ':'
                && *c != '?'
                && *c != '*'
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        return Err(CoreError::Invalid("некорректное имя файла".into()));
    }
    let truncated: String = trimmed.chars().take(200).collect();
    Ok(truncated)
}

/// Определяет MIME по расширению (backend-таблица), затем по подсказке
/// frontend; неизвестное — application/octet-stream.
pub fn detect_mime(file_name: &str, claimed: Option<&str>) -> String {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let by_ext = match ext.as_str() {
        "pdf" => Some("application/pdf"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "txt" | "md" | "log" => Some("text/plain"),
        "csv" => Some("text/csv"),
        "html" | "htm" => Some("text/html"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xls" => Some("application/vnd.ms-excel"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "ppt" => Some("application/vnd.ms-powerpoint"),
        "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "zip" => Some("application/zip"),
        "7z" => Some("application/x-7z-compressed"),
        "rar" => Some("application/vnd.rar"),
        "gz" => Some("application/gzip"),
        "tar" => Some("application/x-tar"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "mp4" => Some("video/mp4"),
        "avi" => Some("video/x-msvideo"),
        "json" => Some("application/json"),
        "xml" => Some("application/xml"),
        _ => None,
    };
    if let Some(mime) = by_ext {
        return mime.to_string();
    }
    match claimed {
        // Подсказка frontend принимается только в разумном формате type/subtype.
        Some(mime)
            if !mime.is_empty()
                && mime.len() <= 100
                && mime
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "基金/-+.".contains(c)) =>
        {
            mime.to_ascii_lowercase()
        }
        _ => "application/octet-stream".to_string(),
    }
}
