-- Связь вложения с content-addressed блобом (Этап 5).
ALTER TABLE attachments
    ADD COLUMN blob_sha256 TEXT REFERENCES blobs(sha256) ON DELETE RESTRICT;

CREATE INDEX ix_attachments_blob ON attachments(blob_sha256);
