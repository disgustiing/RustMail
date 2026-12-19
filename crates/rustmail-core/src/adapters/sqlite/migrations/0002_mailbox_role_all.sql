-- no-transaction
-- Роль 'all' для специального атрибута \All (RFC 6154): пересборка CHECK без потери данных.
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
    modseq       INTEGER,
    flags_synced_modseq INTEGER,
    last_sync_at INTEGER,
    total_count  INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, remote_key),
    CHECK (uid_validity IS NULL OR uid_next IS NOT NULL)
);

INSERT INTO mailboxes_new (
    id, account_id, remote_key, name, role, delimiter, uid_validity, uid_next, modseq,
    flags_synced_modseq, last_sync_at, total_count, unread_count
)
SELECT
    id, account_id, remote_key, name, role, delimiter, uid_validity, uid_next, modseq,
    flags_synced_modseq, last_sync_at, total_count, unread_count
FROM mailboxes;

DROP TABLE mailboxes;
ALTER TABLE mailboxes_new RENAME TO mailboxes;

PRAGMA foreign_keys = ON;
