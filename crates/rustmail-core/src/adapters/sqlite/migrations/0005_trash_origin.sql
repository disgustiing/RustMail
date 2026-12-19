-- Происхождение писем, перемещённых в корзину: нужно для «Восстановить».
-- Ключ — аккаунт и SHA-256 сырого письма: после IMAP MOVE письмо получает
-- новый UID в корзине, но содержимое (и хэш блоба) остаётся прежним.
CREATE TABLE trash_origins (
    account_id        TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    raw_sha256        TEXT NOT NULL,
    origin_mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    created_at        INTEGER NOT NULL,
    PRIMARY KEY (account_id, raw_sha256)
);
