//! Подключение к SQLite (WAL, внешние ключи, busy timeout) и миграции схемы.

use std::time::Duration;

use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
pub use sqlx::SqlitePool;

use crate::error::{CoreError, CoreResult};

/// Размер пула по умолчанию: одно writer-соединение эффективно, читателей несколько.
const DEFAULT_MAX_CONNECTIONS: u32 = 4;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Встроенные миграции: SQL-файлы компилируются в бинарник.
pub static MIGRATOR: Migrator = sqlx::migrate!("src/adapters/sqlite/migrations");

/// Открывает пул SQLite для файла базы по пути.
///
/// Родительские каталоги создаются при необходимости: SQLite умеет создавать
/// сам файл (`create_if_missing`), но не каталоги, и без них возвращает
/// `SQLITE_CANTOPEN`. Схема не создаётся — для неё есть [`migrate`].
pub async fn open_pool(path: &std::path::Path) -> CoreResult<SqlitePool> {
    if path.as_os_str().is_empty() {
        return Err(CoreError::Invalid(
            "путь к базе данных не задан".to_string(),
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                CoreError::Storage(format!(
                    "не удалось создать каталог {}: {err}",
                    parent.display()
                ))
            })?;
        }
    }

    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
        .collation(crate::adapters::sqlite::MESSAGE_TEXT_COLLATION, |a, b| {
            a.to_lowercase().cmp(&b.to_lowercase())
        });

    let pool = SqlitePoolOptions::new()
        .max_connections(DEFAULT_MAX_CONNECTIONS)
        .connect_with(options)
        .await?;

    Ok(pool)
}

/// Применяет неприменённые встроенные миграции. Повторный вызов безопасен.
pub async fn migrate(pool: &SqlitePool) -> CoreResult<()> {
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// Открывает пул и применяет миграции; используется при старте приложения.
pub async fn open_and_migrate(path: &std::path::Path) -> CoreResult<SqlitePool> {
    let pool = open_pool(path).await?;
    if let Err(err) = migrate(&pool).await {
        pool.close().await;
        return Err(err);
    }
    Ok(pool)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sqlx::SqlitePool;

    use super::*;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    /// Уникальный временный каталог под тесты; удаляется вызывающим.
    pub fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustmail-core-{label}-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("временный каталог должен создаться");
        dir
    }

    pub async fn temp_pool(label: &str) -> (PathBuf, SqlitePool) {
        let dir = temp_dir(label);
        let db_path = dir.join("rustmail.db");
        let pool = open_and_migrate(&db_path)
            .await
            .expect("временная база должна открыться и мигрировать");
        (dir, pool)
    }

    pub async fn cleanup(dir: PathBuf, pool: SqlitePool) {
        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[tokio::test]
    async fn pool_applies_sqlite_pragmas() {
        let dir = temp_dir("pragmas");
        let pool = open_pool(&dir.join("rustmail.db"))
            .await
            .expect("пул должен открыться");

        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!(journal_mode.to_lowercase(), "wal");
        assert_eq!(foreign_keys, 1);

        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn open_pool_creates_missing_parent_directories() {
        let dir = temp_dir("nested");
        let db_path = dir.join("a/b/c/rustmail.db");
        assert!(!db_path.parent().unwrap().exists());

        let pool = open_pool(&db_path)
            .await
            .expect("пул должен открыться и создать каталоги");
        assert!(db_path.parent().unwrap().is_dir());

        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn migrations_create_schema_and_fts5() {
        let (dir, pool) = temp_pool("migrate").await;

        for table in [
            "accounts",
            "mailboxes",
            "messages",
            "message_labels",
            "message_bodies",
            "attachments",
            "blobs",
            "message_search",
            "messages_fts",
            "outbox",
            "outbox_attempts",
            "drafts",
            "settings",
        ] {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = ?1 AND type IN ('table','view')",
            )
            .bind(table)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(count, 1, "таблица {table} должна существовать");
        }

        // FTS5 действительно доступен в этой сборке SQLite.
        let version: String = sqlx::query_scalar("SELECT sqlite_version()")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!version.is_empty());
        sqlx::query("INSERT INTO message_search(rowid, subject) VALUES (1, 'проверка fts5')")
            .execute(&pool)
            .await
            .expect("FTS5-триггеры должны работать");
        let hits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH 'fts5'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(hits, 1);

        cleanup(dir, pool).await;
    }

    #[tokio::test]
    async fn migrations_are_idempotent_and_keep_data() {
        let (dir, pool) = temp_pool("idempotent").await;
        sqlx::query("INSERT INTO settings(key, value) VALUES ('theme', 'dark')")
            .execute(&pool)
            .await
            .unwrap();

        migrate(&pool)
            .await
            .expect("повторная миграция не должна падать");

        let value: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'theme'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(value, "dark");

        cleanup(dir, pool).await;
    }

    #[tokio::test]
    async fn migration_failure_is_reported_as_migration_error() {
        let dir = temp_dir("broken");
        let db_path = dir.join("rustmail.db");
        let pool = open_pool(&db_path).await.unwrap();
        // Конфликтующая таблица с тем же именем ломает применение 0001.
        sqlx::query("CREATE TABLE accounts (broken INTEGER)")
            .execute(&pool)
            .await
            .unwrap();

        let err = open_and_migrate(&db_path).await.err();
        assert!(matches!(err, Some(CoreError::Migration(_))));

        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn foreign_keys_are_enforced() {
        let (dir, pool) = temp_pool("fk").await;
        let err = sqlx::query(
            "INSERT INTO mailboxes(account_id, remote_key, name, role) VALUES ('missing', 'INBOX', 'Inbox', 'inbox')",
        )
        .execute(&pool)
        .await
        .err();
        assert!(
            err.is_some(),
            "внешний ключ должен запрещать висячую ссылку"
        );
        cleanup(dir, pool).await;
    }
}
