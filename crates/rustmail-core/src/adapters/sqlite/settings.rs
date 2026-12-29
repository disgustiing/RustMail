//! Хранилище глобальных пользовательских настроек: таблица `settings`
//! (`key`/`value`), созданная миграцией 0001. Отдельной миграции не требует.

use sqlx::SqlitePool;

use crate::adapters::sqlite::map_db_error;
use crate::error::CoreResult;

#[derive(Debug, Clone)]
pub struct SettingsRepo {
    pool: SqlitePool,
}

impl SettingsRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Читает значение по ключу; отсутствующая строка — `Ok(None)`.
    pub async fn get(&self, key: &str) -> CoreResult<Option<String>> {
        let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| map_db_error("settings.get", err))?;
        Ok(row.map(|(value,)| value))
    }

    /// Атомарно сохраняет набор значений: либо все ключи, либо ни одного.
    pub async fn set_many(&self, entries: &[(&str, &str)]) -> CoreResult<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| map_db_error("settings.begin", err))?;
        for (key, value) in entries {
            sqlx::query(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(*key)
            .bind(*value)
            .execute(&mut *tx)
            .await
            .map_err(|err| map_db_error("settings.set", err))?;
        }
        tx.commit()
            .await
            .map_err(|err| map_db_error("settings.commit", err))?;
        Ok(())
    }

    /// Удаляет один ключ; `Ok(false)`, если строки с таким ключом не было.
    pub async fn delete(&self, key: &str) -> CoreResult<bool> {
        let result = sqlx::query("DELETE FROM settings WHERE key = ?1")
            .bind(key)
            .execute(&self.pool)
            .await
            .map_err(|err| map_db_error("settings.delete", err))?;
        Ok(result.rows_affected() > 0)
    }
}
