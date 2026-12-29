-- Очередь отложенного удаления refresh token из SecretStore при удалении
-- OAuth-аккаунта (docs/oauth-architecture.md §14): SQLite-строка и Windows
-- Credential Manager не имеют общей транзакции. Ссылка на секрет фиксируется
-- в той же транзакции, что и удаление аккаунта, и удаляется из очереди только
-- после успешного удаления секрета. Здесь хранится только имя ключа, не токен.
CREATE TABLE oauth_secret_deletions (
    secret_ref TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
