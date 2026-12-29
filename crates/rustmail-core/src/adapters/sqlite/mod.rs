//! SQLite-адаптер: репозитории поверх пула SQLx и полнотекстовый поиск FTS5.

pub mod accounts;
pub mod blobs;
pub mod blocked;
pub mod drafts;
pub mod mailboxes;
pub mod messages;
pub mod search;
pub mod settings;

pub use accounts::{AccountRecord, AccountRepo, SyncState};
pub use blobs::{BlobRecord, BlobRepo};
pub use drafts::DraftRepo;
pub use mailboxes::{MailboxRecord, MailboxRepo, NewMailbox};
pub use messages::{
    AttachmentRecord, MessageBodyRecord, MessageCursor, MessageFilter, MessageRecord, MessageRepo,
    MessageSort, NewAttachment, NewMessage, StagedImapMessage, MESSAGE_TEXT_COLLATION,
};
pub use search::{build_fts_query, search_messages, SearchFilter, SearchHit};
pub use settings::SettingsRepo;

use crate::error::CoreError;

/// Преобразует ошибку SQLx в ошибку ядра; нарушения ограничений схемы
/// помечаются как нарушение целостности.
pub(crate) fn map_db_error(context: &str, err: sqlx::Error) -> CoreError {
    if let sqlx::Error::Database(db_err) = &err {
        use sqlx::error::ErrorKind;
        if matches!(
            db_err.kind(),
            ErrorKind::UniqueViolation
                | ErrorKind::ForeignKeyViolation
                | ErrorKind::CheckViolation
                | ErrorKind::NotNullViolation
        ) {
            return CoreError::Integrity(format!("{context}: {err}"));
        }
    }
    CoreError::Database(err)
}
