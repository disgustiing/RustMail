-- Состояние подтверждённого Gmail-доступа; старые аккаунты остаются unknown.
CREATE TABLE gmail_permissions (
    account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    permission TEXT NOT NULL CHECK (permission IN ('read_only', 'read_write')),
    confirmed_at INTEGER NOT NULL
);
