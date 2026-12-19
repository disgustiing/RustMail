//! Папка (метка) почтового ящика.

use serde::{Deserialize, Serialize};

use super::account::AccountId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MailboxId(pub i64);

/// Роль папки. Провайдеры называют системные папки по-разному; роль — общий язык ядра.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Spam,
    Archive,
    All,
    Custom,
}

impl MailboxRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Trash => "trash",
            Self::Spam => "spam",
            Self::Archive => "archive",
            Self::All => "all",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "inbox" => Some(Self::Inbox),
            "sent" => Some(Self::Sent),
            "drafts" => Some(Self::Drafts),
            "trash" => Some(Self::Trash),
            "spam" => Some(Self::Spam),
            "archive" => Some(Self::Archive),
            "all" => Some(Self::All),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Имена верхнеуровневой папки, которыми серверы без SPECIAL-USE обычно
/// обозначают архив. Вложенные папки (`Work/Archive`) сюда не относятся.
pub fn is_archive_folder_name(name: &str, delimiter: Option<&str>) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(delimiter) = delimiter.map(str::trim).filter(|d| !d.is_empty()) {
        if trimmed.contains(delimiter) {
            return false;
        }
    }
    matches!(
        trimmed.to_lowercase().as_str(),
        "archive" | "archives" | "архив" | "архивы"
    )
}

/// Индекс папки-архива в списке `(роль, имя, delimiter)`.
///
/// Явная роль `archive` (SPECIAL-USE `\Archive`) всегда приоритетна. Если
/// сервер её не сообщил, архивом считается ровно одна пользовательская
/// верхнеуровневая папка с известным именем архива; при неоднозначности
/// (две и больше) архив не выбирается.
pub fn resolve_archive_index(items: &[(MailboxRole, &str, Option<&str>)]) -> Option<usize> {
    if let Some(index) = items
        .iter()
        .position(|(role, _, _)| *role == MailboxRole::Archive)
    {
        return Some(index);
    }
    let mut found = None;
    for (index, (role, name, delimiter)) in items.iter().enumerate() {
        if *role == MailboxRole::Custom && is_archive_folder_name(name, *delimiter) {
            if found.is_some() {
                return None;
            }
            found = Some(index);
        }
    }
    found
}

/// Имена верхнеуровневой папки, которыми серверы без SPECIAL-USE обычно
/// обозначают черновики (Mail.ru не присылает `\Drafts`). Вложенные папки
/// сюда не относятся.
pub fn is_drafts_folder_name(name: &str, delimiter: Option<&str>) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(delimiter) = delimiter.map(str::trim).filter(|d| !d.is_empty()) {
        if trimmed.contains(delimiter) {
            return false;
        }
    }
    matches!(
        trimmed.to_lowercase().as_str(),
        "draft" | "drafts" | "черновик" | "черновики"
    )
}

/// Индекс папки черновиков: явная роль `drafts` (SPECIAL-USE `\Drafts`)
/// приоритетна, иначе — ровно одна верхнеуровневая папка с известным именем.
pub fn resolve_drafts_index(items: &[(MailboxRole, &str, Option<&str>)]) -> Option<usize> {
    if let Some(index) = items
        .iter()
        .position(|(role, _, _)| *role == MailboxRole::Drafts)
    {
        return Some(index);
    }
    let mut found = None;
    for (index, (role, name, delimiter)) in items.iter().enumerate() {
        if *role == MailboxRole::Custom && is_drafts_folder_name(name, *delimiter) {
            if found.is_some() {
                return None;
            }
            found = Some(index);
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mailbox {
    pub id: MailboxId,
    pub account_id: AccountId,
    /// Имя в терминах провайдера: `INBOX`, `[Gmail]/Отправленные`, `Отправленные`.
    pub name: String,
    pub role: MailboxRole,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_round_trip() {
        let json = serde_json::to_string(&MailboxRole::Sent).unwrap();
        assert_eq!(json, "\"sent\"");
        let back: MailboxRole = serde_json::from_str(&json).unwrap();
        assert_eq!(back, MailboxRole::Sent);
    }

    #[test]
    fn custom_role_is_distinct_from_system_roles() {
        assert_ne!(MailboxRole::Custom, MailboxRole::Archive);
    }

    #[test]
    fn archive_name_fallback_requires_single_top_level_archive() {
        let items = [
            (MailboxRole::Inbox, "INBOX", Some("/")),
            (MailboxRole::Custom, "Archive", Some("/")),
        ];
        assert_eq!(resolve_archive_index(&items), Some(1));

        let russian = [(MailboxRole::Custom, "Архив", Some("/"))];
        assert_eq!(resolve_archive_index(&russian), Some(0));

        let nested = [(MailboxRole::Custom, "Work/Archive", Some("/"))];
        assert_eq!(resolve_archive_index(&nested), None);

        let ambiguous = [
            (MailboxRole::Custom, "Archive", Some("/")),
            (MailboxRole::Custom, "Архив", Some("/")),
        ];
        assert_eq!(resolve_archive_index(&ambiguous), None);

        let explicit = [
            (MailboxRole::Custom, "Archive", Some("/")),
            (MailboxRole::Archive, "Keeper", Some("/")),
        ];
        assert_eq!(resolve_archive_index(&explicit), Some(1));

        let system = [
            (MailboxRole::Inbox, "INBOX", None),
            (MailboxRole::Trash, "Trash", None),
            (MailboxRole::Spam, "Junk", None),
        ];
        assert_eq!(resolve_archive_index(&system), None);
    }
}
