-- OAuth 2.0-поля аккаунта (docs/oauth-architecture.md §14–§15).
-- Refresh token в SQLite не хранится: здесь только ссылка на SecretStore
-- (`oauth_secret_ref`), версия ключа ротации и статус.

ALTER TABLE accounts ADD COLUMN oauth_provider TEXT
    CHECK (oauth_provider IS NULL OR oauth_provider IN ('google'));
ALTER TABLE accounts ADD COLUMN oauth_subject TEXT;
ALTER TABLE accounts ADD COLUMN oauth_secret_ref TEXT;
ALTER TABLE accounts ADD COLUMN oauth_secret_version INTEGER
    CHECK (oauth_secret_version IS NULL OR oauth_secret_version >= 1);
ALTER TABLE accounts ADD COLUMN oauth_status TEXT NOT NULL DEFAULT 'active'
    CHECK (oauth_status IN ('active', 'reauth_required'));

CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_oauth_identity
    ON accounts (oauth_provider, oauth_subject)
    WHERE oauth_provider IS NOT NULL AND oauth_subject IS NOT NULL;
