-- Отдельная SMTP-конфигурация аккаунта: имя пользователя и ссылка на секрет.
-- Пароль хранится только в SecretStore (Windows Credential Manager), не в SQLite.
ALTER TABLE accounts ADD COLUMN smtp_username TEXT;
ALTER TABLE accounts ADD COLUMN smtp_secret_ref TEXT;
ALTER TABLE accounts ADD COLUMN smtp_auth TEXT CHECK (smtp_auth IS NULL OR smtp_auth = 'password');
