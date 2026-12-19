//! Доменная модель RustMail: типы, которые не знают ни про протоколы, ни про UI.

pub mod account;
pub mod blob;
pub mod draft;
pub mod mailbox;
pub mod message;
pub mod threading;

pub use account::{Account, AccountId, AuthKind, ProviderKind};
pub use blob::BlobRef;
pub use draft::{BodyFormat, Draft, DraftContent};
pub use mailbox::{Mailbox, MailboxId, MailboxRole};
pub use message::{Address, Flags, Message, MessageId, RemoteId};
