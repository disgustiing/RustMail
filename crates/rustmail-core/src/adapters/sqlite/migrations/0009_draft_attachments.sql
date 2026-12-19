-- Этап 6.5: вложения черновиков.
--
-- Содержимое файла хранится в BlobStore (content-addressed `blobs/<aa>/<sha256>`);
-- здесь — только метаданные и ссылка на блоб. `blob_sha256` учитывается GC как
-- активная ссылка (наряду с messages/attachments/outbox), поэтому блоб вложения
-- черновика не удаляется, пока существует строка.
-- Дубликаты исключены на уровне БД: тот же файл (по содержимому) с тем же именем
-- не может быть добавлен в один черновик дважды.
CREATE TABLE draft_attachments (
    id          INTEGER PRIMARY KEY,
    draft_id    TEXT NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
    blob_sha256 TEXT NOT NULL,
    file_name   TEXT NOT NULL,
    mime_type   TEXT NOT NULL,
    size        INTEGER NOT NULL CHECK (size >= 0),
    created_at  INTEGER NOT NULL,
    UNIQUE (draft_id, blob_sha256, file_name)
);

CREATE INDEX ix_draft_attachments_draft ON draft_attachments(draft_id);
