-- Этап 6.7: нормализованные метаданные рассылок и локальная блокировка отправителей.
-- Старые сообщения получают newsletter_version = 0 и обновляются лениво при открытии.

ALTER TABLE messages ADD COLUMN list_id TEXT;
ALTER TABLE messages ADD COLUMN list_name TEXT;
ALTER TABLE messages ADD COLUMN unsub_https TEXT;
ALTER TABLE messages ADD COLUMN unsub_mailto TEXT;
ALTER TABLE messages ADD COLUMN unsub_one_click INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN list_archive TEXT;
ALTER TABLE messages ADD COLUMN is_newsletter INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN newsletter_version INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_messages_newsletter_list ON messages(account_id, list_id);
CREATE INDEX idx_messages_newsletter_sender ON messages(account_id, from_addr);

CREATE TABLE blocked_senders (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    email      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, email)
);
