//! Ошибки ядра. Один тип на все слои: наружу через IPC уходит код и текст,
//! внутренние детали (SQL, URL, пути) остаются в логах и сообщениях ядра.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("ошибка базы данных: {0}")]
    Database(#[from] sqlx::Error),

    #[error("ошибка миграции базы данных: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    #[error("ошибка файлового хранилища: {0}")]
    Storage(String),

    #[error("некорректный SHA-256: {0}")]
    InvalidSha256(String),

    #[error("повреждённый блоб: {0}")]
    BlobCorrupted(String),

    #[error("нарушение целостности данных: {0}")]
    Integrity(String),

    #[error("некорректные данные: {0}")]
    Invalid(String),

    #[error("не поддерживается на этом этапе: {0}")]
    Unsupported(&'static str),

    #[error("не найдено: {0}")]
    NotFound(String),

    #[error("ошибка хранилища секретов: {0}")]
    Secret(String),

    #[error("ошибка подключения: {0}")]
    Connection(String),

    #[error("ошибка защищённого соединения: {0}")]
    Tls(String),

    #[error("ошибка аутентификации: {0}")]
    Authentication(String),

    #[error("ошибка протокола почтового сервера: {0}")]
    Protocol(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_message_is_human_readable() {
        let err = CoreError::Invalid("пустой адрес".to_string());
        assert_eq!(err.to_string(), "некорректные данные: пустой адрес");
    }
}
