//! Tauri-команды — единственная граница между Svelte и Rust.

pub mod accounts;
pub mod app;
pub mod demo;
pub mod drafts;
mod error;
pub mod gmail;
pub mod html;
pub mod link;
pub mod mail_send;
pub mod messages;
pub mod newsletter;
pub mod oauth;
pub mod save_dialog;
pub mod settings;
pub mod spike;
pub use error::CommandError;

/// Событие `account-synced`: локальные данные аккаунта изменились (после
/// отправки письма или фоновой синхронизации).
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountSynced {
    pub(crate) account_id: String,
}
