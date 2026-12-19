//! Ядро RustMail: доменная модель, порты, адаптеры и сервисы.
//!
//! Крейт не зависит от Tauri и от UI: его можно собрать и протестировать отдельно.
//! Tauri-приложение (`rustmail-app`) вызывает ядро через свои команды IPC.

pub mod adapters;
pub mod db;
pub mod domain;
pub mod error;
pub mod ports;
pub mod services;

pub use error::{CoreError, CoreResult};

/// Версия ядра; приложение показывает её, чтобы было видно, что IPC-вызов дошёл до Rust.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
