-- Начальная схема локального хранения RustMail (architecture.md §9–11).

CREATE TABLE accounts (
    id            TEXT PRIMARY KEY,                      -- uuid v7
    email         TEXT NOT NULL UNIQUE,
    display_name  TEXT,
    kind          TEXT NOT NULL CHECK (kind IN ('imap','gmail')),
    auth_kind     TEXT NOT NULL CHECK (auth_kind IN ('password','oauth2')),
    username      TEXT NOT NULL,
    secret_ref    TEXT NOT NULL,                         -- ключ записи в Credential Manager
    imap_host TEXT, imap_port INTEGER, imap_security TEXT CHECK (imap_security IN ('tls','starttls')),
    smtp_host TEXT, smtp_port INTEGER, smtp_security TEXT CHECK (smtp_security IN ('tls','starttls')),
    -- Курсор Gmail: один на аккаунт, historyId описывает весь ящик, а не метку.
    gmail_history_id        TEXT,
    gmail_history_synced_at INTEGER,
    gmail_full_sync_at      INTEGER,
    -- Достоверна ли проверка отправки: NULL = неизвестно, 0/1 = определено автотестом.
    server_saves_sent       INTEGER CHECK (server_saves_sent IN (0,1)),
    sync_interval_s  INTEGER NOT NULL DEFAULT 300,
    is_enabled    INTEGER NOT NULL DEFAULT 1,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    CHECK (kind <> 'gmail' OR auth_kind = 'oauth2')
);

CREATE TABLE mailboxes (
    id           INTEGER PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_key   TEXT NOT NULL,                          -- имя папки либо labelId
    name         TEXT NOT NULL,                          -- отображаемое имя
    role         TEXT NOT NULL CHECK (role IN ('inbox','sent','drafts','trash','spam','archive','custom')),
    delimiter    TEXT,
    -- Курсор IMAP: на папку. У Gmail-меток эти колонки остаются NULL.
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

-- Учёт content-addressed хранилища (§10). Файл адресуется по sha256, путь вычисляется.
CREATE TABLE blobs (
    sha256     TEXT PRIMARY KEY,                         -- hex, 64 символа
    size       INTEGER NOT NULL,                         -- байт в файле; проверяется при чтении
    created_at INTEGER NOT NULL,
    verified_at INTEGER,
    state      TEXT NOT NULL DEFAULT 'ok' CHECK (state IN ('ok','damaged')),
    orphan_since INTEGER                                 -- NULL = есть ссылки; иначе время сиротства
);
CREATE INDEX ix_blobs_orphan ON blobs(orphan_since);

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_uid      INTEGER,                             -- IMAP
    remote_id       TEXT,                                -- Gmail message.id
    uid_validity    INTEGER,
    rfc_message_id  TEXT,
    thread_key      TEXT NOT NULL,
    subject         TEXT NOT NULL DEFAULT '',
    from_addr       TEXT NOT NULL,                       -- JSON-массив адресов
    to_addr         TEXT NOT NULL,
    cc_addr         TEXT NOT NULL DEFAULT '[]',
    sent_at         INTEGER NOT NULL,
    size            INTEGER NOT NULL DEFAULT 0,
    flags           INTEGER NOT NULL DEFAULT 0,          -- bitflags
    has_attachments INTEGER NOT NULL DEFAULT 0,
    has_remote_content INTEGER NOT NULL DEFAULT 0,
    snippet         TEXT NOT NULL DEFAULT '',
    blob_sha256     TEXT REFERENCES blobs(sha256) ON DELETE RESTRICT,  -- письмо целиком
    sanitizer_version INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    CHECK (remote_uid IS NOT NULL OR remote_id IS NOT NULL)
);
CREATE UNIQUE INDEX ux_messages_imap   ON messages(account_id, uid_validity, remote_uid) WHERE remote_uid IS NOT NULL;
CREATE UNIQUE INDEX ux_messages_gmail  ON messages(account_id, remote_id)             WHERE remote_id IS NOT NULL;
CREATE INDEX ix_messages_list ON messages(account_id, sent_at DESC);
CREATE INDEX ix_messages_thread ON messages(account_id, thread_key);
CREATE INDEX ix_messages_blob ON messages(blob_sha256);

-- Принадлежность письма «папкам»: 1 строка для IMAP, N для Gmail.
CREATE TABLE message_labels (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, mailbox_id)
);
CREATE INDEX ix_labels_mailbox ON message_labels(mailbox_id);

CREATE TABLE message_bodies (
    message_id  INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    html_safe   TEXT,                                    -- результат ammonia
    text_plain  TEXT                                     -- html2text, для сниппетов и поиска
);

CREATE TABLE attachments (
    id         INTEGER PRIMARY KEY,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    part_path  TEXT NOT NULL,                            -- "1.2" — путь в BODYSTRUCTURE/payload
    filename   TEXT NOT NULL DEFAULT '',
    mime       TEXT NOT NULL DEFAULT 'application/octet-stream',
    size       INTEGER NOT NULL DEFAULT 0,
    content_id TEXT,                                     -- для inline/cid
    is_inline  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX ix_attachments_message ON attachments(message_id);

-- Только текст для поиска; внешняя «контентная» таблица FTS5.
CREATE TABLE message_search (
    rowid       INTEGER PRIMARY KEY,
    subject     TEXT NOT NULL DEFAULT '',
    sender      TEXT NOT NULL DEFAULT '',
    recipients  TEXT NOT NULL DEFAULT '',
    body        TEXT NOT NULL DEFAULT ''
);

CREATE VIRTUAL TABLE messages_fts USING fts5(
    subject, sender, recipients, body,
    content = 'message_search', content_rowid = 'rowid',
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 4'
);

CREATE TRIGGER trg_message_search_ai AFTER INSERT ON message_search BEGIN
    INSERT INTO messages_fts(rowid, subject, sender, recipients, body)
    VALUES (new.rowid, new.subject, new.sender, new.recipients, new.body);
END;

CREATE TRIGGER trg_message_search_ad AFTER DELETE ON message_search BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, subject, sender, recipients, body)
    VALUES ('delete', old.rowid, old.subject, old.sender, old.recipients, old.body);
END;

CREATE TRIGGER trg_message_search_au AFTER UPDATE ON message_search BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, subject, sender, recipients, body)
    VALUES ('delete', old.rowid, old.subject, old.sender, old.recipients, old.body);
    INSERT INTO messages_fts(rowid, subject, sender, recipients, body)
    VALUES (new.rowid, new.subject, new.sender, new.recipients, new.body);
END;

CREATE TABLE outbox (
    id         INTEGER PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    payload    TEXT NOT NULL,                            -- JSON OutgoingMessage
    raw_sha256 TEXT REFERENCES blobs(sha256) ON DELETE RESTRICT,
    send_at    INTEGER NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    state      TEXT NOT NULL CHECK (state IN ('queued','sending','uncertain','sent','failed','canceled')),
    message_id_header TEXT NOT NULL,
    sent_copy  INTEGER NOT NULL DEFAULT 0 CHECK (sent_copy IN (0,1,2)),
    uncertain_since INTEGER,
    probe_state TEXT NOT NULL DEFAULT 'never'
                CHECK (probe_state IN ('never','found','not_found','unavailable')),
    probe_at    INTEGER,
    confirmed_by TEXT CHECK (confirmed_by IN ('smtp','server_copy','user')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX ix_outbox_due ON outbox(state, send_at);
CREATE INDEX ix_outbox_raw_sha ON outbox(raw_sha256);

CREATE TABLE outbox_attempts (
    id          INTEGER PRIMARY KEY,
    outbox_id   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
    started_at  INTEGER NOT NULL,
    finished_at INTEGER,
    trigger     TEXT NOT NULL DEFAULT 'auto' CHECK (trigger IN ('auto','user_retry')),
    message_id_header TEXT NOT NULL,
    phase       TEXT NOT NULL CHECK (phase IN ('connecting','greeting','auth','mail_from',
                                               'rcpt_to','data_prompt','body_sent','reply_received')),
    result      TEXT CHECK (result IN ('accepted','rejected','transient','connection_lost','uncertain')),
    smtp_code   INTEGER,
    error       TEXT,
    pid         INTEGER
);
CREATE INDEX ix_outbox_attempts ON outbox_attempts(outbox_id, id DESC);

CREATE TABLE drafts (
    id         INTEGER PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    payload    TEXT NOT NULL,                            -- JSON OutgoingMessage
    updated_at INTEGER NOT NULL
);

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
