//! Единый выбор почтового backend по типу аккаунта и авторизации.

use crate::adapters::sqlite::AccountRecord;
use crate::domain::account::{AuthKind, OAuthProvider};
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncBackend {
    GmailRest,
    Imap,
}

impl SyncBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GmailRest => "gmail_rest",
            Self::Imap => "imap",
        }
    }
}

pub fn backend_for(account: &AccountRecord) -> CoreResult<SyncBackend> {
    match (
        account.kind.as_str(),
        account.auth_kind,
        account.oauth_provider,
    ) {
        ("gmail", AuthKind::Oauth2, Some(OAuthProvider::Google)) => Ok(SyncBackend::GmailRest),
        ("imap", AuthKind::Password, None) => Ok(SyncBackend::Imap),
        _ => Err(CoreError::Unsupported(
            "тип аккаунта не поддерживает синхронизацию",
        )),
    }
}
