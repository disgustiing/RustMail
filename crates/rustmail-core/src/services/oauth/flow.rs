//! Поток подключения Gmail OAuth: начать авторизацию → дождаться loopback
//! callback → обменять код на токены → сохранить аккаунт (или переавторизовать
//! существующий). Частично созданных аккаунтов и повреждённых действующих
//! аккаунтов при неуспехе не остаётся.

use std::sync::Arc;

use tokio::sync::oneshot;
use uuid::Uuid;

use super::callback::{CallbackError, CallbackOutcome, LoopbackListener, CALLBACK_TIMEOUT};
use super::google::{
    begin_authorization_for_gmail_access, begin_authorization_with_gmail, AuthorizationStart,
};
use super::provider::{validate_client_id, GOOGLE_TOKEN_URL};
use super::provider::{GOOGLE_GMAIL_MODIFY_SCOPE, GOOGLE_GMAIL_READONLY_SCOPE, GOOGLE_SCOPES};
use super::token_manager::{deletable_oauth_secret, oauth_secret_ref, Resource, TokenManager};
use super::{OAuthBackend, TokenError, TokenFailure, TokenSet, UserIdentity};
use crate::adapters::sqlite::{AccountRecord, AccountRepo};
use crate::domain::account::GmailPermission;
use crate::domain::account::{AuthKind, OAuthProvider, OAuthStatus};
use crate::error::{CoreError, CoreResult, OAuthError, OAuthFailureInfo};
use crate::ports::SecretStore;

/// Какие Gmail-scopes запрошены в authorization request. Нужно, чтобы по
/// OAuth 2.0 (RFC 6749 §5.1) правильно трактовать отсутствие поля `scope`
/// в ответе token endpoint: оно означает, что выдан ровно запрошенный набор.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestedGmailScope {
    /// `openid email profile gmail.readonly` — первичное подключение,
    /// повторная авторизация и отдельное согласие на чтение.
    ReadOnly,
    /// `openid email profile gmail.modify` — отдельное согласие на запись.
    Write,
}

fn gmail_permission_from_scopes(scopes: &[String]) -> GmailPermission {
    if scopes
        .iter()
        .any(|scope| scope == GOOGLE_GMAIL_MODIFY_SCOPE)
    {
        GmailPermission::ReadWrite
    } else if scopes
        .iter()
        .any(|scope| scope == GOOGLE_GMAIL_READONLY_SCOPE)
    {
        GmailPermission::ReadOnly
    } else {
        GmailPermission::Unknown
    }
}

/// Сопоставляет granted scopes из token response с контекстом запроса.
///
/// Поле `scope` в token response необязательно, если выданный набор совпадает
/// с запрошенным. Поэтому при `None`:
/// - для read-only запроса подтверждается только чтение (минимальный запрошенный
///   Gmail-scope; повышение до записи невозможно);
/// - для write consent повышение не выводится из отсутствия поля — нужен явный
///   `gmail.modify` в ответе (безопасное правило существующего write-потока).
fn resolve_gmail_permission(
    requested: RequestedGmailScope,
    reported: Option<&[String]>,
) -> GmailPermission {
    match reported {
        Some(scopes) => gmail_permission_from_scopes(scopes),
        None => match requested {
            RequestedGmailScope::ReadOnly => GmailPermission::ReadOnly,
            RequestedGmailScope::Write => GmailPermission::Unknown,
        },
    }
}

/// Проверяет, что в ответе явно перечислены все запрошенные OIDC и Gmail скоупы.
fn reported_scopes_confirm(requested: RequestedGmailScope, reported: Option<&[String]>) -> bool {
    let Some(scopes) = reported else {
        return false;
    };
    let gmail_scope = match requested {
        RequestedGmailScope::ReadOnly => GOOGLE_GMAIL_READONLY_SCOPE,
        RequestedGmailScope::Write => GOOGLE_GMAIL_MODIFY_SCOPE,
    };
    GOOGLE_SCOPES
        .iter()
        .all(|required| scopes.iter().any(|scope| scope.as_str() == *required))
        && scopes.iter().any(|scope| scope == gmail_scope)
}

/// Начатое подключение: listener уже слушает loopback, authorization URL готов.
pub struct GmailConnectStart {
    pub listener: LoopbackListener,
    pub start: AuthorizationStart,
    pub redirect_uri: String,
    pub authorization_url: String,
    requested_scope: RequestedGmailScope,
}

impl std::fmt::Debug for GmailConnectStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GmailConnectStart")
            .field("redirect_uri", &self.redirect_uri)
            .field("authorization_url", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedAccount {
    pub account_id: String,
    pub email: String,
}

fn now_ts() -> i64 {
    super::now_unix()
}

async fn wait_callback(
    listener: LoopbackListener,
    expected_state: &str,
    cancel: oneshot::Receiver<()>,
) -> CoreResult<CallbackOutcome> {
    listener
        .wait(expected_state, CALLBACK_TIMEOUT, cancel)
        .await
        .map_err(map_callback_error)
}

fn map_callback_error(err: CallbackError) -> CoreError {
    CoreError::OAuth(match err {
        CallbackError::Cancelled => OAuthError::Cancelled,
        CallbackError::Timeout => OAuthError::Timeout,
        CallbackError::StateMismatch => OAuthError::StateMismatch,
        CallbackError::Invalid | CallbackError::Io => OAuthError::CallbackInvalid,
    })
}

fn map_token_error(err: TokenError) -> CoreError {
    CoreError::OAuth(match err {
        TokenError::InvalidGrant => OAuthError::ExchangeFailed,
        TokenError::Denied => OAuthError::Denied,
        TokenError::Unavailable => OAuthError::Unavailable,
        TokenError::Protocol => OAuthError::ExchangeFailed,
        TokenError::NotConfigured => OAuthError::NotConfigured,
    })
}

fn map_exchange_failure(err: TokenFailure) -> CoreError {
    let kind = err.kind;
    let Some(diagnostics) = err.diagnostics else {
        return map_token_error(kind);
    };
    let info = Box::new(OAuthFailureInfo {
        category: diagnostics.category,
        http_status: diagnostics.http_status,
        oauth_error: diagnostics.oauth_error,
        description: diagnostics.description,
    });
    CoreError::OAuth(match kind {
        TokenError::Denied => OAuthError::Denied,
        TokenError::NotConfigured => OAuthError::NotConfigured,
        TokenError::Unavailable => OAuthError::UnavailableRejected(info),
        TokenError::InvalidGrant | TokenError::Protocol => OAuthError::ExchangeRejected(info),
    })
}

fn valid_email(email: &str) -> bool {
    let trimmed = email.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 320
        && !trimmed.chars().any(char::is_control)
        && trimmed.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        })
}

struct CodeExchangeOutcome {
    tokens: TokenSet,
    /// `subject` — стабильный OIDC sub, `email` — нормализованный адрес.
    identity: UserIdentity,
    refresh_token: Option<String>,
}

pub struct OAuthService<B: OAuthBackend> {
    backend: Arc<B>,
    accounts: AccountRepo,
    secrets: Arc<dyn SecretStore>,
    tokens: Arc<TokenManager<B>>,
}

impl<B: OAuthBackend + 'static> OAuthService<B> {
    pub fn new(backend: Arc<B>, accounts: AccountRepo, secrets: Arc<dyn SecretStore>) -> Self {
        let tokens = Arc::new(TokenManager::new(
            backend.clone(),
            secrets.clone(),
            accounts.clone(),
        ));
        Self {
            backend,
            accounts,
            secrets,
            tokens,
        }
    }

    pub fn tokens(&self) -> Arc<TokenManager<B>> {
        self.tokens.clone()
    }

    /// Начинает подключение нового Gmail-аккаунта: проверяет compile-time
    /// конфигурацию через бэкенд, поднимает loopback listener и строит
    /// authorization URL. При незаданной конфигурации браузер не открывается.
    pub async fn begin_gmail(&self) -> CoreResult<GmailConnectStart> {
        // Первичное подключение запрашивает чтение Gmail вместе с OIDC:
        // без gmail.readonly Gmail REST отклоняет первый же запрос (403
        // insufficient_scope). Запись (gmail.modify) — отдельное согласие.
        self.begin_gmail_with_scope(true, false).await
    }

    async fn begin_gmail_with_scope(
        &self,
        gmail_scope: bool,
        requested_write: bool,
    ) -> CoreResult<GmailConnectStart> {
        let client_id = self.backend.client_id();
        if validate_client_id(client_id).is_err() {
            return Err(CoreError::from(OAuthError::NotConfigured));
        }
        let listener = LoopbackListener::bind()
            .await
            .map_err(|_| CoreError::OAuth(OAuthError::CallbackInvalid))?;
        let redirect_uri = listener.redirect_uri();
        let start = if requested_write {
            begin_authorization_for_gmail_access(
                client_id,
                &redirect_uri,
                GOOGLE_TOKEN_URL,
                Some(GOOGLE_GMAIL_MODIFY_SCOPE),
                false,
            )?
        } else {
            begin_authorization_with_gmail(client_id, &redirect_uri, GOOGLE_TOKEN_URL, gmail_scope)?
        };
        let authorization_url = start.authorization_url.clone();
        let requested_scope = if requested_write {
            RequestedGmailScope::Write
        } else {
            RequestedGmailScope::ReadOnly
        };
        Ok(GmailConnectStart {
            listener,
            start,
            redirect_uri,
            authorization_url,
            requested_scope,
        })
    }

    /// Повторно запрашивает OIDC + `gmail.readonly` для существующего аккаунта.
    /// Read-only URL содержит `include_granted_scopes`, но подтверждение доступа
    /// определяется результатом token exchange, а не этим параметром.
    /// Завершается тем же `finish_gmail_reauth`: тот же sub, без дубликата.
    pub async fn begin_gmail_consent(&self, account_id: &str) -> CoreResult<GmailConnectStart> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.auth_kind != AuthKind::Oauth2
            || record.oauth_provider != Some(OAuthProvider::Google)
        {
            return Err(CoreError::Unsupported(
                "доступ к Gmail доступен только Gmail OAuth-аккаунту",
            ));
        }
        self.begin_gmail_with_scope(true, false).await
    }

    pub async fn begin_gmail_write_consent(
        &self,
        account_id: &str,
    ) -> CoreResult<GmailConnectStart> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.kind != "gmail"
            || record.auth_kind != AuthKind::Oauth2
            || record.oauth_provider != Some(OAuthProvider::Google)
        {
            return Err(CoreError::Unsupported(
                "разрешение записи доступно только Gmail OAuth-аккаунту",
            ));
        }
        self.begin_gmail_with_scope(true, true).await
    }

    /// Начинает повторную авторизацию существующего OAuth-аккаунта.
    pub async fn begin_gmail_reauth(&self, account_id: &str) -> CoreResult<GmailConnectStart> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.auth_kind != AuthKind::Oauth2
            || record.oauth_provider != Some(OAuthProvider::Google)
        {
            return Err(CoreError::Unsupported(
                "повторная OAuth-авторизация доступна только Gmail OAuth-аккаунту",
            ));
        }
        self.begin_gmail().await
    }

    /// Завершает подключение нового аккаунта.
    pub async fn finish_gmail(
        &self,
        start: GmailConnectStart,
        cancel: oneshot::Receiver<()>,
    ) -> CoreResult<ConnectedAccount> {
        let GmailConnectStart {
            listener,
            start,
            redirect_uri,
            ..
        } = start;
        let outcome = wait_callback(listener, &start.csrf_state, cancel).await?;
        let exchanged = self
            .exchange_and_identify(outcome, &start.pkce_verifier, &redirect_uri)
            .await?;
        self.create_oauth_account(exchanged).await
    }

    /// Завершает повторную авторизацию существующего аккаунта. До успешного
    /// обмена и проверки email действующий аккаунт не изменяется.
    pub async fn finish_gmail_reauth(
        &self,
        account_id: &str,
        start: GmailConnectStart,
        cancel: oneshot::Receiver<()>,
    ) -> CoreResult<ConnectedAccount> {
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.auth_kind != AuthKind::Oauth2
            || record.oauth_provider != Some(OAuthProvider::Google)
        {
            return Err(CoreError::Unsupported(
                "повторная OAuth-авторизация доступна только Gmail OAuth-аккаунту",
            ));
        }
        let GmailConnectStart {
            listener,
            start,
            redirect_uri,
            requested_scope,
            ..
        } = start;
        let outcome = wait_callback(listener, &start.csrf_state, cancel).await?;
        let exchanged = self
            .exchange_and_identify(outcome, &start.pkce_verifier, &redirect_uri)
            .await?;
        // Личность повторной авторизации определяется стабильным OIDC sub,
        // а не email: смена адреса у Google не должна отклонять вход и не
        // должна создавать второй аккаунт.
        if record.oauth_subject.as_deref() != Some(exchanged.identity.subject.as_str()) {
            return Err(CoreError::OAuth(OAuthError::CallbackInvalid));
        }
        if requested_scope == RequestedGmailScope::Write {
            if !reported_scopes_confirm(requested_scope, exchanged.tokens.granted_scopes.as_deref())
            {
                return Err(CoreError::OAuth(OAuthError::GmailWriteScopeRequired));
            }
            // Старый refresh token может не иметь новых прав; без нового
            // сохраняем прежний read-only режим и секрет.
            if exchanged.refresh_token.is_none() {
                return Err(CoreError::OAuth(OAuthError::GmailWriteRefreshRequired));
            }
        }
        if exchanged.refresh_token.is_none() {
            self.ensure_refresh_token_available(&record).await?;
        }
        let permission = if requested_scope == RequestedGmailScope::Write {
            GmailPermission::ReadWrite
        } else {
            resolve_gmail_permission(requested_scope, exchanged.tokens.granted_scopes.as_deref())
        };
        // Повторное согласие на запись не меняет адрес аккаунта до
        // атомарного переключения секрета и разрешения.
        let email = if requested_scope == RequestedGmailScope::Write {
            record.email.clone()
        } else {
            self.apply_oauth_email(&record, &exchanged.identity.email)
                .await?
        };
        if let Some(refresh_token) = exchanged.refresh_token.as_deref() {
            self.switch_refresh_token(&record.id, refresh_token, permission)
                .await?;
        } else if permission == GmailPermission::Unknown {
            self.accounts.clear_gmail_permission(&record.id).await?;
        } else {
            self.accounts
                .set_gmail_permission(&record.id, permission)
                .await?;
        }
        self.tokens.clear_account(account_id);
        if permission != GmailPermission::Unknown {
            self.tokens.seed_access_token(
                account_id,
                Resource::Gmail,
                exchanged.tokens.access_token,
                exchanged.tokens.expires_at,
            );
        }
        Ok(ConnectedAccount {
            account_id: record.id,
            email,
        })
    }

    async fn exchange_and_identify(
        &self,
        outcome: CallbackOutcome,
        pkce_verifier: &str,
        redirect_uri: &str,
    ) -> CoreResult<CodeExchangeOutcome> {
        let code = match outcome {
            CallbackOutcome::Authorized { code, .. } => code,
            CallbackOutcome::Denied { .. } => return Err(CoreError::OAuth(OAuthError::Denied)),
        };
        let tokens = self
            .backend
            .exchange_code(&code, pkce_verifier, redirect_uri)
            .await
            .map_err(map_exchange_failure)?;
        let identity = self
            .backend
            .user_identity(&tokens.access_token)
            .await
            .map_err(map_exchange_failure)?;
        let email = identity.email.trim().to_ascii_lowercase();
        if !valid_email(&email) {
            return Err(CoreError::OAuth(OAuthError::ExchangeFailed));
        }
        let subject = identity.subject.trim().to_string();
        if subject.is_empty() || subject.len() > 255 {
            return Err(CoreError::OAuth(OAuthError::ExchangeFailed));
        }
        let refresh_token = tokens
            .refresh_token
            .clone()
            .filter(|token| !token.is_empty());
        Ok(CodeExchangeOutcome {
            tokens,
            identity: UserIdentity { subject, email },
            refresh_token,
        })
    }

    /// Обновляет email OAuth-аккаунта при смене адреса у провайдера.
    /// Конфликт с другим аккаунтом отклоняется до изменения токенов.
    async fn apply_oauth_email(
        &self,
        record: &AccountRecord,
        new_email: &str,
    ) -> CoreResult<String> {
        if record.email == new_email {
            return Ok(record.email.clone());
        }
        if let Some(other) = self.accounts.find_by_email(new_email).await? {
            if other.id != record.id {
                return Err(CoreError::Invalid(
                    "аккаунт с таким email уже добавлен".into(),
                ));
            }
        }
        if !self
            .accounts
            .update_oauth_email(&record.id, new_email)
            .await?
        {
            return Err(CoreError::NotFound("аккаунт не найден".into()));
        }
        Ok(new_email.to_string())
    }

    async fn create_oauth_account(
        &self,
        exchanged: CodeExchangeOutcome,
    ) -> CoreResult<ConnectedAccount> {
        // Повторное подключение того же Google-аккаунта — переавторизация.
        // Идентичность — (провайдер, OIDC sub), не email.
        let email = exchanged.identity.email.clone();
        let subject = exchanged.identity.subject.clone();
        if let Some(existing) = self
            .accounts
            .find_by_oauth_identity(OAuthProvider::Google, &subject)
            .await?
        {
            if exchanged.refresh_token.is_none() {
                self.ensure_refresh_token_available(&existing).await?;
            }
            let permission = resolve_gmail_permission(
                RequestedGmailScope::ReadOnly,
                exchanged.tokens.granted_scopes.as_deref(),
            );
            let email = self.apply_oauth_email(&existing, &email).await?;
            if let Some(refresh_token) = exchanged.refresh_token.as_deref() {
                self.switch_refresh_token(&existing.id, refresh_token, permission)
                    .await?;
            } else if permission == GmailPermission::Unknown {
                self.accounts.clear_gmail_permission(&existing.id).await?;
            } else {
                self.accounts
                    .set_gmail_permission(&existing.id, permission)
                    .await?;
            }
            self.tokens.clear_account(&existing.id);
            // OIDC-only токен не пригоден для Gmail API и никогда не попадает
            // в кэш Resource::Gmail. При сохранённом старом refresh token
            // TokenManager запросит пригодный access token сам.
            if permission != GmailPermission::Unknown {
                self.tokens.seed_access_token(
                    &existing.id,
                    Resource::Gmail,
                    exchanged.tokens.access_token,
                    exchanged.tokens.expires_at,
                );
            }
            return Ok(ConnectedAccount {
                account_id: existing.id,
                email,
            });
        }

        let id = Uuid::now_v7().to_string();
        let secret_ref = oauth_secret_ref(&id, 1);
        let refresh_token = exchanged
            .refresh_token
            .as_deref()
            .ok_or(CoreError::OAuth(OAuthError::ExchangeFailed))?;
        self.secrets
            .set(&secret_ref, refresh_token)
            .map_err(|_| CoreError::from(OAuthError::Storage))?;
        let now = now_ts();
        let record = AccountRecord {
            id: id.clone(),
            email: email.clone(),
            display_name: None,
            kind: "gmail".into(),
            auth_kind: AuthKind::Oauth2,
            username: email.clone(),
            // Парольного секрета у OAuth-аккаунта нет; поле NOT NULL в схеме
            // заполняется пустой строкой и никогда не читается как пароль.
            secret_ref: String::new(),
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
            smtp_username: None,
            smtp_secret_ref: None,
            smtp_auth: None,
            gmail_history_id: None,
            gmail_history_synced_at: None,
            gmail_full_sync_at: None,
            server_saves_sent: None,
            sync_interval_s: 900,
            is_enabled: true,
            created_at: now,
            updated_at: now,
            oauth_provider: Some(OAuthProvider::Google),
            oauth_subject: Some(subject),
            oauth_secret_ref: Some(secret_ref.clone()),
            oauth_secret_version: Some(1),
            oauth_status: OAuthStatus::Active,
        };
        let permission = resolve_gmail_permission(
            RequestedGmailScope::ReadOnly,
            exchanged.tokens.granted_scopes.as_deref(),
        );
        if let Err(err) = self.accounts.create(&record).await {
            // Частичный аккаунт не оставляем: секрет новых сирот не переживает ошибку.
            self.discard_unused_secret(&id, &secret_ref).await;
            return Err(err);
        }
        if permission == GmailPermission::Unknown {
            self.accounts.clear_gmail_permission(&id).await?;
        } else {
            self.accounts.set_gmail_permission(&id, permission).await?;
        }
        // В кэш Resource::Gmail попадает только access token, для которого
        // подтверждён хотя бы gmail.readonly: OIDC-only токен Gmail API
        // отклоняет с 403 insufficient_scope.
        if permission != GmailPermission::Unknown {
            self.tokens.seed_access_token(
                &id,
                Resource::Gmail,
                exchanged.tokens.access_token,
                exchanged.tokens.expires_at,
            );
        }
        Ok(ConnectedAccount {
            account_id: id,
            email: exchanged.identity.email,
        })
    }

    async fn ensure_refresh_token_available(&self, record: &AccountRecord) -> CoreResult<()> {
        let (secret_ref, _) = record.oauth_secret_ref()?;
        deletable_oauth_secret(record)?;
        if self
            .secrets
            .get(secret_ref)
            .map_err(|_| CoreError::from(OAuthError::Storage))?
            .is_none()
        {
            return Err(CoreError::OAuth(OAuthError::ReauthRequired));
        }
        Ok(())
    }

    /// Ротация refresh token для существующего аккаунта:
    /// сохранить новый секрет → CAS-переключение ссылки → удалить старый.
    async fn switch_refresh_token(
        &self,
        account_id: &str,
        new_refresh: &str,
        permission: GmailPermission,
    ) -> CoreResult<()> {
        // Тот же per-account мьютекс, что и у ротации в token manager:
        // писатели смены версии секрета не перекрываются и не затирают
        // секрет друг друга в общем ключе `v{n+1}`.
        let _guard = self.tokens.lock_account(account_id).await;
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.auth_kind != AuthKind::Oauth2 {
            return Err(CoreError::Unsupported(
                "переавторизация доступна только OAuth-аккаунту",
            ));
        }
        let (old_ref, old_version) = record.oauth_secret_ref()?;
        let old_ref = old_ref.to_string();
        // Проверяем, что текущая ссылка принадлежит аккаунту (неизвестные не трогаем).
        deletable_oauth_secret(&record)?;
        let new_version = old_version + 1;
        let new_ref = oauth_secret_ref(&record.id, new_version);
        self.secrets
            .set(&new_ref, new_refresh)
            .map_err(|_| CoreError::from(OAuthError::Storage))?;
        let switched_result = self
            .accounts
            .switch_oauth_secret_with_permission(
                &record.id,
                &old_ref,
                old_version,
                &new_ref,
                new_version,
                permission,
            )
            .await;
        let switched = match switched_result {
            Ok(switched) => switched,
            Err(err) => {
                self.discard_unused_secret(&record.id, &new_ref).await;
                return Err(err);
            }
        };
        if !switched {
            let still_referenced = self.accounts.get(&record.id).await?.is_some_and(|current| {
                current.oauth_secret_ref.as_deref() == Some(new_ref.as_str())
            });
            if !still_referenced {
                self.discard_unused_secret(&record.id, &new_ref).await;
            }
            return Err(CoreError::OAuth(OAuthError::Storage));
        }
        if let Err(err) = self.secrets.delete(&old_ref) {
            tracing::warn!(error = %err, "не удалось удалить старый OAuth-секрет после ротации");
            if let Err(err) = self
                .accounts
                .enqueue_secret_deletion(&old_ref, &record.id, now_ts())
                .await
            {
                tracing::warn!(error = %err, "не удалось поставить старый OAuth-секрет в очередь удаления");
            }
        }
        let _ = self
            .accounts
            .set_oauth_status(&record.id, OAuthStatus::Active)
            .await;
        Ok(())
    }

    async fn discard_unused_secret(&self, account_id: &str, secret_ref: &str) {
        if self.secrets.delete(secret_ref).is_err() {
            let _ = self
                .accounts
                .enqueue_secret_deletion(secret_ref, account_id, now_ts())
                .await;
        }
    }
}

#[cfg(test)]
pub(crate) fn map_exchange_failure_for_test(err: TokenFailure) -> crate::CoreError {
    map_exchange_failure(err)
}
