//! Сервисы ядра поверх портов и адаптеров.

pub mod accounts;
pub mod background_sync;
pub mod draft_attachments;
pub mod drafts;
pub mod gmail;
pub mod gmail_write;
pub mod idle_watcher;
pub mod images;
pub mod mail_send;
pub mod maintenance;
pub mod notifications;
pub mod oauth;
pub mod settings;
pub mod sync;
pub mod sync_backend;
pub mod sync_coordinator;
pub mod unsubscribe;
