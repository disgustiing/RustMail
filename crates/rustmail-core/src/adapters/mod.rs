//! Адаптеры инфраструктуры: IMAP, SQLite, файловое хранилище блобов и секреты.

pub mod files;
pub mod https;
pub mod imap;
pub mod mime;
pub mod newsletter;
pub mod secrets;
pub mod smtp;
pub mod sqlite;

pub use imap::ImapClient;
pub use secrets::{MemorySecretStore, WindowsSecretStore};
pub use smtp::{build_mime, SmtpTransport};
