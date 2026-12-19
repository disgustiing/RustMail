//! Глобальные настройки приватности (этап 6.7.1).
//!
//! Хранятся в существующей таблице `settings` (`adapters::sqlite::settings`).
//! Настройки общие для всех аккаунтов; значения по умолчанию безопасны:
//! One-Click отписка подтверждается, внешние изображения не загружаются
//! автоматически. Отсутствующие или некорректные значения заменяются
//! значениями по умолчанию без ошибки.

use serde::{Deserialize, Serialize};

use crate::adapters::sqlite::settings::SettingsRepo;
use crate::error::CoreResult;

pub const ONE_CLICK_CONFIRM_KEY: &str = "privacy.one_click_confirm";
pub const AUTO_LOAD_IMAGES_KEY: &str = "privacy.auto_load_images";
pub const NOTIFY_NEW_MAIL_KEY: &str = "notifications.new_mail";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Показывать подтверждение перед каждым One-Click POST (RFC 8058).
    pub one_click_confirm: bool,
    /// Загружать внешние изображения сразу при открытии письма.
    pub auto_load_images: bool,
    /// Показывать системные уведомления о новых письмах во «Входящих».
    pub notify_new_mail: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            one_click_confirm: true,
            auto_load_images: false,
            notify_new_mail: true,
        }
    }
}

impl AppSettings {
    /// Собирает настройки из сырых значений хранилища. `None` и любые
    /// нераспознанные строки дают безопасное значение по умолчанию.
    pub fn from_stored(
        one_click_confirm: Option<&str>,
        auto_load_images: Option<&str>,
        notify_new_mail: Option<&str>,
    ) -> Self {
        let defaults = Self::default();
        Self {
            one_click_confirm: parse_bool(one_click_confirm).unwrap_or(defaults.one_click_confirm),
            auto_load_images: parse_bool(auto_load_images).unwrap_or(defaults.auto_load_images),
            notify_new_mail: parse_bool(notify_new_mail).unwrap_or(defaults.notify_new_mail),
        }
    }
}

fn parse_bool(raw: Option<&str>) -> Option<bool> {
    match raw.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("true") => Some(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// Загружает настройки; отсутствующие ключи и некорректные значения
/// заменяются безопасными значениями по умолчанию.
pub async fn load(repo: &SettingsRepo) -> CoreResult<AppSettings> {
    let one_click = repo.get(ONE_CLICK_CONFIRM_KEY).await?;
    let auto_images = repo.get(AUTO_LOAD_IMAGES_KEY).await?;
    let notify_mail = repo.get(NOTIFY_NEW_MAIL_KEY).await?;
    Ok(AppSettings::from_stored(
        one_click.as_deref(),
        auto_images.as_deref(),
        notify_mail.as_deref(),
    ))
}

/// Сохраняет настройки в существующую таблицу `settings`.
pub async fn save(repo: &SettingsRepo, settings: &AppSettings) -> CoreResult<()> {
    let one_click = if settings.one_click_confirm {
        "true"
    } else {
        "false"
    };
    let auto_images = if settings.auto_load_images {
        "true"
    } else {
        "false"
    };
    let notify_mail = if settings.notify_new_mail {
        "true"
    } else {
        "false"
    };
    repo.set_many(&[
        (ONE_CLICK_CONFIRM_KEY, one_click),
        (AUTO_LOAD_IMAGES_KEY, auto_images),
        (NOTIFY_NEW_MAIL_KEY, notify_mail),
    ])
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe() {
        assert_eq!(
            AppSettings::from_stored(None, None, None),
            AppSettings {
                one_click_confirm: true,
                auto_load_images: false,
                notify_new_mail: true,
            }
        );
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let parsed = AppSettings::from_stored(Some("maybe"), Some("yes"), Some("on"));
        assert!(parsed.one_click_confirm);
        assert!(!parsed.auto_load_images);
        assert!(parsed.notify_new_mail);
        let parsed = AppSettings::from_stored(Some(""), Some(" "), Some(""));
        assert_eq!(parsed, AppSettings::default());
    }

    #[test]
    fn valid_values_are_parsed() {
        let parsed = AppSettings::from_stored(Some("false"), Some("TRUE"), Some("false"));
        assert!(!parsed.one_click_confirm);
        assert!(parsed.auto_load_images);
        assert!(!parsed.notify_new_mail);
        let parsed = AppSettings::from_stored(Some(" true "), Some("false"), Some(" true "));
        assert!(parsed.one_click_confirm);
        assert!(!parsed.auto_load_images);
        assert!(parsed.notify_new_mail);
    }
}
