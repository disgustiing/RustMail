-- IMAP UID и UIDVALIDITY относятся к конкретной папке, а не ко всему аккаунту.
-- Gmail продолжает использовать messages.remote_id и message_labels без изменений.
CREATE TABLE imap_locations (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    uid_validity INTEGER NOT NULL CHECK (uid_validity > 0),
    uid INTEGER NOT NULL CHECK (uid > 0),
    UNIQUE (mailbox_id, uid_validity, uid)
);

-- Старую запись привязываем только при единственной известной связи с папкой.
-- Неоднозначные письма и строки без папки остаются нетронутыми.
INSERT INTO imap_locations(message_id, mailbox_id, uid_validity, uid)
SELECT m.id, l.mailbox_id, m.uid_validity, m.remote_uid
FROM messages m
JOIN accounts a ON a.id = m.account_id
JOIN message_labels l ON l.message_id = m.id
JOIN mailboxes b ON b.id = l.mailbox_id AND b.account_id = m.account_id
WHERE a.kind = 'imap' AND a.auth_kind = 'password'
  AND m.remote_id IS NULL AND m.remote_uid > 0 AND m.uid_validity > 0
  AND (SELECT COUNT(*) FROM message_labels x WHERE x.message_id = m.id) = 1;

DROP INDEX ux_messages_imap;
CREATE INDEX ix_imap_locations_mailbox ON imap_locations(mailbox_id, uid_validity, uid);

-- Подготовленные новые поколения хранятся отдельно от видимого локального кэша.
-- После успешной замены они удаляются в той же транзакции.
CREATE TABLE imap_sync_stage (
    run_id TEXT NOT NULL,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY (run_id, uid)
);
CREATE INDEX ix_imap_sync_stage_mailbox ON imap_sync_stage(mailbox_id);

-- Подготовленные EML и вложения не считаются сиротами во время смены поколения.
CREATE TABLE imap_stage_blobs (
    run_id TEXT NOT NULL,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE RESTRICT,
    PRIMARY KEY (run_id, sha256)
);
CREATE INDEX ix_imap_stage_blobs_sha ON imap_stage_blobs(sha256);
