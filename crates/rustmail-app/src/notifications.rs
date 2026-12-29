//! Системные уведомления Windows о новых входящих письмах (Этап 8.3).
//!
//! Реализация `NewMailSink` из ядра: проверяет настройку и неблокирующе
//! показывает нативный тост Windows. Любая ошибка логируется и не влияет на
//! синхронизацию. Показ намеренно не ждёт завершения: синхронизация только
//! ставит задачу в очередь.
//!
//! Windows 10/11 не показывает тост упакованному как обычный Win32-процесс
//! приложению, если его AppUserModelID не зарегистрирован ярлыком в меню
//! «Пуск». Поэтому перед первым показом создаётся (или обновляется) ярлык
//! `%APPDATA%\Microsoft\Windows\Start Menu\Programs\RustMail.lnk` с тем же
//! AppUserModelID, что и идентификатор Tauri-приложения.

use std::sync::Arc;

use async_trait::async_trait;
use rustmail_core::adapters::sqlite::settings::SettingsRepo;
use rustmail_core::db::SqlitePool;
use rustmail_core::services::notifications::{NewMailEvent, NewMailSink};
use rustmail_core::services::settings;
use tauri::AppHandle;

pub struct TauriMailSink {
    app: AppHandle,
    pool: SqlitePool,
}

impl TauriMailSink {
    pub fn new(app: AppHandle, pool: SqlitePool) -> Self {
        Self { app, pool }
    }
}

#[async_trait]
impl NewMailSink for TauriMailSink {
    async fn show(&self, event: NewMailEvent) -> Result<(), String> {
        let pool = self.pool.clone();
        let app_id = self.app.config().identifier.clone();
        tracing::info!(
            app_id = %app_id,
            new_count = event.new_count,
            "уведомление принято к отправке"
        );
        // Не ждём ни чтения настроек, ни показа тоста: синхронизация не
        // блокируется системным уведомлением.
        tauri::async_runtime::spawn(async move {
            let repo = SettingsRepo::new(pool);
            match settings::load(&repo).await {
                Ok(settings) if !settings.notify_new_mail => {
                    tracing::debug!("показ уведомлений отключён настройкой");
                    return;
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "не удалось прочитать настройку уведомлений");
                }
            }
            match tauri::async_runtime::spawn_blocking(move || show_toast(&app_id, &event)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "не удалось показать системное уведомление");
                }
                Err(err) => {
                    tracing::warn!(error = %err, "задача показа уведомления прервана");
                }
            }
        });
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::path::{Path, PathBuf};

    use rustmail_core::services::notifications::NewMailEvent;
    use windows::core::{Interface, HSTRING};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        IShellLinkW, SHChangeNotify, ShellLink, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    };
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    };

    use super::{escape_xml, SHORTCUT_NAME};

    /// Держит COM инициализированным только на время вызова, если инициализировали
    /// его мы сами. Потоки Tokio не обязаны иметь инициализированный COM, без
    /// этого вызовы WinRT возвращают `CO_E_NOTINITIALIZED`.
    struct ComGuard(bool);

    impl ComGuard {
        fn init() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // RPC_E_CHANGED_MODE (уже инициализирован в другом режиме) — не ошибка,
            // но и CoUninitialize тогда не наш.
            Self(hr.is_ok())
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Путь к ярлыку приложения в меню «Пуск».
    pub fn shortcut_path(app_name: &str) -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join(format!("{app_name}.lnk")),
        )
    }

    fn shortcut_is_current(lnk: &Path, exe: &Path, app_id: &str) -> bool {
        let Ok(link) =
            (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) })
        else {
            return false;
        };
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return false;
        };
        let lnk_h = HSTRING::from(lnk.to_string_lossy().as_ref());
        if unsafe { persist.Load(&lnk_h, STGM_READ) }.is_err() {
            return false;
        }
        let mut buf = [0u16; 1024];
        if unsafe { link.GetPath(&mut buf, std::ptr::null_mut(), 0) }.is_err() {
            return false;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let target = String::from_utf16_lossy(&buf[..len]);
        if target.to_lowercase() != exe.to_string_lossy().to_lowercase() {
            return false;
        }
        let Ok(store) = link.cast::<IPropertyStore>() else {
            return false;
        };
        match unsafe { store.GetValue(&PKEY_AppUserModel_ID) } {
            Ok(value) => value.to_string() == app_id,
            Err(_) => false,
        }
    }

    /// Создаёт или обновляет ярлык в меню «Пуск» с AppUserModelID приложения.
    fn register_app_id(app_id: &str, exe: &Path) -> Result<PathBuf, String> {
        let lnk = shortcut_path(SHORTCUT_NAME)
            .ok_or_else(|| "не удалось определить папку меню «Пуск» (APPDATA)".to_string())?;
        if shortcut_is_current(&lnk, exe, app_id) {
            tracing::debug!(shortcut = %lnk.display(), "ярлык AUMID уже актуален");
            return Ok(lnk);
        }
        if let Some(dir) = lnk.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("не удалось создать папку меню «Пуск»: {err}"))?;
        }
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|err| format!("CoCreateInstance(ShellLink): {err}"))?;
            let exe_h = HSTRING::from(exe.to_string_lossy().as_ref());
            link.SetPath(&exe_h)
                .map_err(|err| format!("SetPath: {err}"))?;
            link.SetDescription(&HSTRING::from("RustMail — почтовый клиент"))
                .map_err(|err| format!("SetDescription: {err}"))?;
            link.SetIconLocation(&exe_h, 0)
                .map_err(|err| format!("SetIconLocation: {err}"))?;
            let store: IPropertyStore = link
                .cast()
                .map_err(|err| format!("IPropertyStore: {err}"))?;
            let value = PROPVARIANT::from(app_id);
            store
                .SetValue(&PKEY_AppUserModel_ID, &value)
                .map_err(|err| format!("SetValue(AppUserModelID): {err}"))?;
            store
                .Commit()
                .map_err(|err| format!("Commit(AppUserModelID): {err}"))?;
            let persist: IPersistFile =
                link.cast().map_err(|err| format!("IPersistFile: {err}"))?;
            let lnk_h = HSTRING::from(lnk.to_string_lossy().as_ref());
            persist
                .Save(&lnk_h, true)
                .map_err(|err| format!("Save ярлыка: {err}"))?;
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
        tracing::info!(shortcut = %lnk.display(), "ярлык AUMID зарегистрирован");
        Ok(lnk)
    }

    fn notification_setting_name(setting: NotificationSetting) -> &'static str {
        match setting {
            NotificationSetting::Enabled => "enabled",
            NotificationSetting::DisabledForApplication => "disabled_for_application",
            NotificationSetting::DisabledForUser => "disabled_for_user",
            NotificationSetting::DisabledByGroupPolicy => "disabled_by_group_policy",
            NotificationSetting::DisabledByManifest => "disabled_by_manifest",
            _ => "unknown",
        }
    }

    pub fn show_toast(app_id: &str, event: &NewMailEvent) -> Result<(), String> {
        show_toast_text(app_id, event.title(), &event.body())
    }

    pub fn show_toast_text(app_id: &str, title: &str, body: &str) -> Result<(), String> {
        let _com = ComGuard::init();
        let exe = std::env::current_exe()
            .map_err(|err| format!("не удалось определить путь к exe: {err}"))?;
        let _lnk = register_app_id(app_id, &exe)?;

        let xml = format!(
            "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
            escape_xml(title),
            escape_xml(body),
        );
        let document = XmlDocument::new().map_err(|err| format!("XmlDocument: {err}"))?;
        document
            .LoadXml(&HSTRING::from(xml))
            .map_err(|err| format!("LoadXml: {err}"))?;
        let toast = ToastNotification::CreateToastNotification(&document)
            .map_err(|err| format!("CreateToastNotification: {err}"))?;
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))
            .map_err(|err| format!("CreateToastNotifierWithId({app_id}): {err}"))?;
        match notifier.Setting() {
            Ok(setting) => {
                tracing::info!(
                    setting = notification_setting_name(setting),
                    "состояние уведомлений Windows для приложения"
                );
                if setting != NotificationSetting::Enabled {
                    tracing::warn!(
                        setting = notification_setting_name(setting),
                        "уведомления для приложения отключены в параметрах Windows"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "не удалось прочитать состояние уведомлений Windows");
            }
        }
        tracing::info!(app_id, "вызов ToastNotification.Show");
        notifier
            .Show(&toast)
            .map_err(|err| format!("ToastNotification.Show({app_id}): {err}"))?;
        // Успешный HRESULT означает лишь, что платформа приняла тост; факт
        // отображения зависит от параметров Windows и проверяется вручную.
        tracing::info!(app_id, "ToastNotification.Show вернул успех");
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn show_toast(app_id: &str, event: &NewMailEvent) -> Result<(), String> {
    if crate::setup::diagnostic_profile_enabled() {
        // Иначе Windows перезапишет ярлык обычного RustMail в меню «Пуск».
        return Ok(());
    }
    win::show_toast(app_id, event)
}

#[cfg(not(target_os = "windows"))]
fn show_toast(_app_id: &str, _event: &NewMailEvent) -> Result<(), String> {
    Err("системные уведомления поддерживаются только в Windows".into())
}

#[cfg(target_os = "windows")]
pub(crate) fn show_toast_text(app_id: &str, title: &str, body: &str) -> Result<(), String> {
    if crate::setup::diagnostic_profile_enabled() {
        return Err("уведомления отключены в SMTP TEST PROFILE".into());
    }
    win::show_toast_text(app_id, title, body)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn show_toast_text(_app_id: &str, _title: &str, _body: &str) -> Result<(), String> {
    Err("системные уведомления поддерживаются только в Windows".into())
}

/// Тексты диагностического тестового уведомления (этап 6.7.1).
pub const TEST_NOTIFICATION_TITLE: &str = "RustMail — тестовое уведомление";
pub const TEST_NOTIFICATION_BODY: &str =
    "Если вы видите это сообщение, системные уведомления работают";

/// Отправляет тестовое уведомление через переданный механизм показа.
/// Не читает настройки, почту и базу данных: только вызов Windows Toast
/// и диагностические логи без персональных данных.
pub fn send_test_notification_with<F>(app_id: &str, show: F) -> Result<(), String>
where
    F: FnOnce(&str, &str, &str) -> Result<(), String>,
{
    tracing::info!(app_id, "запрос тестового системного уведомления");
    match show(app_id, TEST_NOTIFICATION_TITLE, TEST_NOTIFICATION_BODY) {
        Ok(()) => {
            tracing::info!(
                app_id,
                api_result = "ok",
                "тестовое уведомление: ToastNotification.Show вернул успех"
            );
            Ok(())
        }
        Err(err) => {
            tracing::warn!(
                app_id,
                api_result = "error",
                error = %err,
                "тестовое уведомление: ошибка Windows API"
            );
            Err(err)
        }
    }
}

/// Имя ярлыка в меню «Пуск»; от него не зависит AUMID.
const SHORTCUT_NAME: &str = "RustMail";

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Создаёт общий для приложения пайплайн уведомлений.
pub fn build_notifier(
    app: AppHandle,
    pool: SqlitePool,
) -> Arc<rustmail_core::services::notifications::NewMailNotifier> {
    Arc::new(
        rustmail_core::services::notifications::NewMailNotifier::new(Arc::new(TauriMailSink::new(
            app, pool,
        ))),
    )
}
