//! Команды о самом приложении: проверка, что IPC доходит до Rust и до ядра.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub core_version: String,
    pub identifier: String,
}

#[tauri::command]
pub fn app_info(app: tauri::AppHandle) -> AppInfo {
    let package = app.package_info();

    AppInfo {
        name: package.name.clone(),
        version: package.version.to_string(),
        core_version: rustmail_core::VERSION.to_string(),
        identifier: app.config().identifier.clone(),
    }
}
