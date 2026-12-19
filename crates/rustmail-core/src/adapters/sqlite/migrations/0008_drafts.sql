-- Этап 6.4: полноценная система черновиков.
--
-- Таблица `drafts` из 0001_init.sql (INTEGER PK + JSON payload) никогда не
-- использовалась кодом (ни одной записи она получить не могла), поэтому
-- пересоздаётся с явными колонками. Пользовательские данные не затрагиваются.
DROP TABLE IF EXISTS drafts;

CREATE TABLE drafts (
    id                  TEXT PRIMARY KEY,       -- uuid v7, устойчивый ID черновика
    account_id          TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id          TEXT NOT NULL,          -- стабильный RFC Message-ID серверной копии
    to_addr             TEXT NOT NULL DEFAULT '[]',
    cc_addr             TEXT NOT NULL DEFAULT '[]',
    bcc_addr            TEXT NOT NULL DEFAULT '[]',
    subject             TEXT NOT NULL DEFAULT '',
    body                TEXT NOT NULL DEFAULT '',
    body_html           TEXT,
    body_format         TEXT NOT NULL DEFAULT 'text' CHECK (body_format IN ('text','html')),
    remote_uid          INTEGER,                -- UID копии в папке Drafts (NULL — ещё не на сервере)
    remote_uid_validity INTEGER,
    remote_key          TEXT,                   -- remote_key папки Drafts, где лежит копия
    last_sync_at        INTEGER,
    sync_error          TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);

CREATE INDEX ix_drafts_account ON drafts(account_id, updated_at DESC);
CREATE INDEX ix_drafts_message_id ON drafts(message_id);
