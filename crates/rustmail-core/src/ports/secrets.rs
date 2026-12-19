//! Порт хранилища секретов (пароли и токены вне SQLite).

use crate::error::CoreResult;

pub trait SecretStore: Send + Sync {
    /// Сохраняет секрет под ключом `key`, перезаписывая прежнее значение.
    fn set(&self, key: &str, secret: &str) -> CoreResult<()>;

    /// Возвращает секрет или `None`, если записи нет.
    fn get(&self, key: &str) -> CoreResult<Option<String>>;

    /// Удаляет секрет; отсутствие записи не является ошибкой.
    fn delete(&self, key: &str) -> CoreResult<()>;
}
