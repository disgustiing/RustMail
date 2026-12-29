-- Безопасный Blob GC: очередь двухфазного удаления и запрет новых ссылок
-- на блоб, пока он находится в процессе удаления.
--
-- Состояния записи:
--   pending     — намерение удалить блоб; файл ещё не перемещён. Публикация
--                 блоба может отменить строку очереди, проверив файл.
--   quarantined — файл атомарно перемещён в `<root>/trash/<quarantine_name>`.
--   deleted     — строка `blobs` удалена, файл остался только в карантине.
-- Строка очереди удаляется последней, после физического удаления карантина.
CREATE TABLE blob_deletions (
    sha256          TEXT PRIMARY KEY,
    quarantine_name TEXT NOT NULL UNIQUE,
    kind            TEXT NOT NULL CHECK (kind IN ('orphan', 'unknown')),
    state           TEXT NOT NULL CHECK (state IN ('pending', 'quarantined', 'deleted')),
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_blob_deletions_state ON blob_deletions(state);
CREATE INDEX IF NOT EXISTS ix_blob_deletions_quarantine_name ON blob_deletions(quarantine_name);

-- Ускоряет проверку вложений черновиков как владельцев блоба.
CREATE INDEX IF NOT EXISTS ix_draft_attachments_blob ON draft_attachments(blob_sha256);

-- Пока блоб в очереди удаления, новые ссылки на него запрещены на уровне БД.
-- Разрешённый путь публикации сначала проверяет наличие файла и удаляет строку
-- очереди в той же транзакции, что и создание ссылки.
CREATE TRIGGER trg_messages_blob_deletion_bi
BEFORE INSERT ON messages
WHEN NEW.blob_sha256 IS NOT NULL
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_messages_blob_deletion_bu
BEFORE UPDATE OF blob_sha256 ON messages
WHEN NEW.blob_sha256 IS NOT NULL
 AND (OLD.blob_sha256 IS NULL OR OLD.blob_sha256 <> NEW.blob_sha256)
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_attachments_blob_deletion_bi
BEFORE INSERT ON attachments
WHEN NEW.blob_sha256 IS NOT NULL
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_attachments_blob_deletion_bu
BEFORE UPDATE OF blob_sha256 ON attachments
WHEN NEW.blob_sha256 IS NOT NULL
 AND (OLD.blob_sha256 IS NULL OR OLD.blob_sha256 <> NEW.blob_sha256)
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_outbox_blob_deletion_bi
BEFORE INSERT ON outbox
WHEN NEW.raw_sha256 IS NOT NULL
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.raw_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_outbox_blob_deletion_bu
BEFORE UPDATE OF raw_sha256 ON outbox
WHEN NEW.raw_sha256 IS NOT NULL
 AND (OLD.raw_sha256 IS NULL OR OLD.raw_sha256 <> NEW.raw_sha256)
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.raw_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_draft_attachments_blob_deletion_bi
BEFORE INSERT ON draft_attachments
WHEN EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;

CREATE TRIGGER trg_draft_attachments_blob_deletion_bu
BEFORE UPDATE OF blob_sha256 ON draft_attachments
WHEN (OLD.blob_sha256 <> NEW.blob_sha256)
 AND EXISTS (SELECT 1 FROM blob_deletions d WHERE d.sha256 = NEW.blob_sha256)
BEGIN
    SELECT RAISE(ABORT, 'blob deletion in progress');
END;
