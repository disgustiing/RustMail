//! Письмо: метаданные, адреса, флаги. Тело и вложения живут в blob-хранилище.

use bitflags::bitflags;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::account::AccountId;
use super::blob::BlobRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(pub i64);

/// Провайдерский идентификатор письма: то, по чему его ищут на сервере.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteId {
    Imap {
        mailbox_id: i64,
        uid_validity: u32,
        uid: u32,
    },
    Gmail {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u32 {
        const SEEN      = 0b0000_0001;
        const ANSWERED  = 0b0000_0010;
        const FLAGGED   = 0b0000_0100;
        const DRAFT     = 0b0000_1000;
        const FORWARDED = 0b0001_0000;
        const DELETED   = 0b0010_0000;
    }
}

// `bitflags` со включённым `serde` сериализует флаги строкой ("SEEN | FLAGGED")
// и игнорирует `#[serde(transparent)]`. Для IPC нужен стабильный числовой формат,
// поэтому сериализация задана вручную: битовая маска u32.
impl Serialize for Flags {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.bits())
    }
}

impl<'de> Deserialize<'de> for Flags {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Flags::from_bits_truncate(u32::deserialize(deserializer)?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub account_id: AccountId,
    pub remote: RemoteId,
    /// Ключ треда: `References[0]`, иначе `In-Reply-To`, иначе нормализованная тема.
    pub thread_key: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub sent_at: DateTime<Utc>,
    pub size: u64,
    pub flags: Flags,
    pub labels: Vec<String>,
    pub has_attachments: bool,
    pub has_remote_content: bool,
    pub snippet: String,
    pub blob: Option<BlobRef>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_combine_and_keep_known_bits() {
        let flags = Flags::SEEN | Flags::FLAGGED;
        assert!(flags.contains(Flags::SEEN));
        assert!(!flags.contains(Flags::ANSWERED));
        assert_eq!(flags.bits(), 0b0000_0101);
    }

    #[test]
    fn unknown_flag_bits_are_dropped_on_deserialize() {
        // 0b1000_0001: бит SEEN плюс неизвестный бит, который должен быть отброшен.
        let flags: Flags = serde_json::from_str("129").unwrap();
        assert_eq!(flags, Flags::SEEN);
    }

    #[test]
    fn flags_serialize_as_bit_mask() {
        let json = serde_json::to_string(&(Flags::SEEN | Flags::FLAGGED)).unwrap();
        assert_eq!(json, "5");
    }

    #[test]
    fn remote_id_round_trip() {
        let id = RemoteId::Imap {
            mailbox_id: 5,
            uid_validity: 42,
            uid: 7,
        };
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"imap","mailbox_id":5,"uid_validity":42,"uid":7}"#
        );
        let back: RemoteId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
    }
}
