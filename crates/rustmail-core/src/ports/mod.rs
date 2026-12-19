//! Порты: интерфейсы, которые ядро предоставляет адаптерам и использует в сервисах.

pub mod imap;
pub mod mail;
pub mod secrets;

pub use imap::{
    FetchFlagsRequest, FetchOutcome, FetchRequest, FetchedMessage, IdleCycleOutcome,
    IdleWatchRequest, ImapAppend, ImapCredentials, ImapEndpoint, ImapFetch, ImapIdle, ImapProbe,
    RemoteFlags, RemoteMailbox, SelectedMailbox, StoreSeenRequest,
};
pub use mail::{
    DeliveryOutcome, MailRecipient, MailTransport, OutboundEnvelope, OutboundMail, SmtpConfig,
    SmtpCredentials,
};
pub use secrets::SecretStore;
