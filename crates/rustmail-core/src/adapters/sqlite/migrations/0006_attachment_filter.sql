-- Скрепка и фильтр «С вложениями» означают одно: у письма есть обычное
-- вложение (не встроенная CID-картинка). Пересчитываем старые записи по
-- сохранённым метаданным вложений без удаления данных.
UPDATE messages
SET has_attachments = EXISTS (
    SELECT 1
    FROM attachments a
    WHERE a.message_id = messages.id
      AND NOT (a.is_inline = 1 AND a.content_id IS NOT NULL)
)
WHERE has_attachments <> EXISTS (
    SELECT 1
    FROM attachments a
    WHERE a.message_id = messages.id
      AND NOT (a.is_inline = 1 AND a.content_id IS NOT NULL)
);

-- Ускоряет список папки с фильтром по наличию вложений.
CREATE INDEX IF NOT EXISTS ix_messages_account_attachments_sent
    ON messages (account_id, has_attachments, sent_at DESC, id DESC);
