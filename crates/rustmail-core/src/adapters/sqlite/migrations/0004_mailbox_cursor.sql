-- no-transaction
-- Разделяем курсор синхронизации и UIDNEXT сервера:
--   last_uid — наибольший UID, успешно обработанный для текущего UIDVALIDITY;
--   uid_next — значение UIDNEXT из SELECT, не использованное для FETCH.
PRAGMA foreign_keys = OFF;

CREATE TABLE mailboxes_new (
    id           INTEGER PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_key   TEXT NOT NULL,
    name         TEXT NOT NULL,
    role         TEXT NOT NULL CHECK (role IN ('inbox','sent','drafts','trash','spam','archive','all','custom')),
    delimiter    TEXT,
    uid_validity INTEGER,
    uid_next     INTEGER,
    last_uid     INTEGER,
    modseq       INTEGER,
    flags_synced_modseq INTEGER,
    last_sync_at INTEGER,
    total_count  INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, remote_key),
    CHECK ((uid_next IS NULL AND last_uid IS NULL) OR uid_validity IS NOT NULL),
    CHECK (uid_next IS NULL OR uid_next > 0),
    CHECK (last_uid IS NULL OR last_uid >= 0)
);

INSERT INTO mailboxes_new (
    id, account_id, remote_key, name, role, delimiter, uid_validity, uid_next, last_uid,
    modseq, flags_synced_modseq, last_sync_at, total_count, unread_count
)
SELECT
    id, account_id, remote_key, name, role, delimiter, uid_validity, uid_next,
    CASE
        WHEN uid_validity IS NULL THEN NULL
        ELSE MAX(
            COALESCE(uid_next, 0),
            COALESCE((
                SELECT MAX(m.remote_uid)
                FROM message_labels l
                JOIN messages m ON m.id = l.message_id
                WHERE l.mailbox_id = mailboxes.id
                  AND m.uid_validity = mailboxes.uid_validity
                  AND m.remote_uid IS NOT NULL
            ), 0)
        )
    END,
    modseq, flags_synced_modseq, last_sync_at, total_count, unread_count
FROM mailboxes;

DROP TABLE mailboxes;
ALTER TABLE mailboxes_new RENAME TO mailboxes;

PRAGMA foreign_keys = ON;
