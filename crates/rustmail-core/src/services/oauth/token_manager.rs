//! Централизованный token manager (docs/oauth-architecture.md §12).
//!
//! - access token — только в памяти, ключ кэша `(account_id, resource)`;
//! - refresh token — только в SecretStore (Windows Credential Manager под Windows);
//! - конкурентные refresh одного аккаунта сериализуются async-мьютексом;
//! - ротация refresh token: перечитать строку → сохранить новый секрет →
//!   переключить ссылку в SQLite (CAS по `oauth_secret_ref` и версии) →
//!   положить access token в кэш → удалить старый секрет. Цепочка выполняется
//!   отдельной задачей, которая удерживает мьютекс аккаунта до конца, поэтому
//!   отмена ожидающего запроса не отпускает блокировку раньше времени, не
//!   теряет ни старый, ни новый секрет и не запускает второй refresh тем же
//!   старым refresh token.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::provider::{GOOGLE_GMAIL_MODIFY_SCOPE, GOOGLE_GMAIL_READONLY_SCOPE};
use super::{now_unix, OAuthBackend};
use crate::adapters::sqlite::{AccountRecord, AccountRepo};
use crate::domain::account::{AuthKind, GmailPermission, OAuthStatus};
use crate::error::{CoreError, CoreResult, OAuthError};
use crate::ports::SecretStore;

pub use crate::domain::account::{
    is_owned_oauth_secret_key, is_owned_oauth_secret_ref, oauth_secret_ref, OAUTH_SECRET_PREFIX,
};

/// Ресурс, для которого запрашивается access token. Кэш раздельный по ресурсам:
/// разные scope/аудитории никогда не делят один access token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resource {
    /// Google: ресурс для будущих Gmail REST и XOAUTH2 SMTP/IMAP.
    Gmail,
}

impl Resource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
        }
    }
}

struct CachedAccess {
    access_token: String,
    expires_at: Option<i64>,
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
type AccessCache = Arc<Mutex<HashMap<(String, Resource), CachedAccess>>>;

/// Запас свежести access token (docs/oauth-architecture.md §12.2): 120 с.
const REFRESH_SKEW_S: i64 = 120;

fn cache_put(
    cache: &AccessCache,
    account_id: &str,
    resource: Resource,
    access_token: String,
    expires_at: Option<i64>,
) {
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(
        (account_id.to_string(), resource),
        CachedAccess {
            access_token,
            expires_at,
        },
    );
}

fn cache_clear(cache: &AccessCache, account_id: &str) {
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.retain(|(id, _), _| id != account_id);
}

pub struct TokenManager<B: OAuthBackend> {
    backend: Arc<B>,
    secrets: Arc<dyn SecretStore>,
    accounts: AccountRepo,
    cache: AccessCache,
    refresh_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    clock: Clock,
    /// Запас до истечения access token, после которого он обновляется заранее.
    refresh_skew_s: i64,
}

impl<B: OAuthBackend> TokenManager<B> {
    pub fn new(backend: Arc<B>, secrets: Arc<dyn SecretStore>, accounts: AccountRepo) -> Self {
        Self {
            backend,
            secrets,
            accounts,
            cache: Arc::new(Mutex::new(HashMap::new())),
            refresh_locks: Mutex::new(HashMap::new()),
            clock: Arc::new(now_unix),
            refresh_skew_s: REFRESH_SKEW_S,
        }
    }

    /// Подменяет часы (тесты истечения `expires_at`).
    pub fn with_clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    /// Блокировка операций, меняющих refresh-секрет аккаунта (ротация в
    /// token manager и переавторизация в `OAuthService`), чтобы два писателя
    /// не целились одновременно в одну и ту же версию ключа `v{n+1}`.
    pub async fn lock_account(&self, account_id: &str) -> OwnedMutexGuard<()> {
        self.lock_for(account_id).lock_owned().await
    }

    fn lock_for(&self, account_id: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self
            .refresh_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks
            .entry(account_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn cached_fresh(&self, account_id: &str, resource: Resource) -> Option<String> {
        let cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = cache.get(&(account_id.to_string(), resource))?;
        match entry.expires_at {
            Some(expires_at) if expires_at - self.refresh_skew_s <= self.now() => None,
            _ => Some(entry.access_token.clone()),
        }
    }

    fn put_cache(
        &self,
        account_id: &str,
        resource: Resource,
        access_token: String,
        expires_at: Option<i64>,
    ) {
        cache_put(&self.cache, account_id, resource, access_token, expires_at);
    }

    /// Кладёт access token в память сразу после подключения/переавторизации.
    pub fn seed_access_token(
        &self,
        account_id: &str,
        resource: Resource,
        access_token: String,
        expires_at: Option<i64>,
    ) {
        self.put_cache(account_id, resource, access_token, expires_at);
    }

    /// Удаляет access token аккаунта из памяти (выход, удаление, повторная авторизация).
    pub fn clear_account(&self, account_id: &str) {
        cache_clear(&self.cache, account_id);
    }

    /// Возвращает действующий access token для `(account_id, resource)`.
    pub async fn access_token(&self, account_id: &str, resource: Resource) -> CoreResult<String> {
        let started = Instant::now();
        if let Some(token) = self.cached_fresh(account_id, resource) {
            return Ok(token);
        }
        let lock = self.lock_for(account_id);
        // Owned guard: при ротации он переезжает в задачу сохранения и
        // удерживается до её завершения, даже если вызывающий запрос отменён.
        let guard = lock.lock_owned().await;
        // Другой запрос мог уже обновить токен, пока мы ждали мьютекс.
        if let Some(token) = self.cached_fresh(account_id, resource) {
            return Ok(token);
        }
        let record = self
            .accounts
            .get(account_id)
            .await?
            .ok_or_else(|| CoreError::NotFound("аккаунт не найден".into()))?;
        if record.auth_kind != AuthKind::Oauth2 {
            return Err(CoreError::Unsupported(
                "refresh access token доступен только OAuth-аккаунту",
            ));
        }
        let permission_before = if resource == Resource::Gmail {
            let permission = self.accounts.gmail_permission(account_id).await?;
            if permission == GmailPermission::Unknown {
                self.clear_account(account_id);
                tracing::warn!(
                    stage = "refresh",
                    error_code = "oauth_gmail_scope_required",
                    http_request_sent = false,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "Gmail-разрешение не подтверждено; обновление токена не запускается"
                );
                return Err(CoreError::from(OAuthError::GmailScopeRequired));
            }
            permission
        } else {
            GmailPermission::Unknown
        };
        let (secret_ref, version) = record.oauth_secret_ref().inspect_err(|_| {
            tracing::warn!(
                stage = "secret_ref",
                error_code = "oauth_secret_ref_invalid",
                http_request_sent = false,
                duration_ms = started.elapsed().as_millis() as u64,
                "неверная ссылка на OAuth-секрет"
            );
        })?;
        let secret_ref = secret_ref.to_string();
        let refresh_token = self
            .secrets
            .get(&secret_ref)
            .map_err(|_| {
                tracing::warn!(
                    stage = "secret_read",
                    error_code = "oauth_storage_failed",
                    http_request_sent = false,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "не удалось прочитать OAuth-секрет"
                );
                CoreError::from(OAuthError::Storage)
            })?
            .ok_or_else(|| {
                tracing::warn!(
                    stage = "secret_read",
                    error_code = "oauth_reauth_required",
                    http_request_sent = false,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "OAuth-секрет отсутствует"
                );
                CoreError::from(OAuthError::ReauthRequired)
            })?;

        tracing::debug!(
            stage = "refresh",
            resource = resource.as_str(),
            http_request_sent = false,
            "начато обновление access token"
        );

        let tokens = match self.backend.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(super::TokenError::InvalidGrant) | Err(super::TokenError::Denied) => {
                tracing::warn!(
                    stage = "refresh",
                    error_code = "oauth_reauth_required",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "refresh token отклонён"
                );
                self.clear_account(account_id);
                let _ = self
                    .accounts
                    .set_oauth_status(account_id, OAuthStatus::ReauthRequired)
                    .await;
                return Err(CoreError::from(OAuthError::ReauthRequired));
            }
            Err(super::TokenError::Unavailable) => {
                tracing::warn!(
                    stage = "refresh",
                    error_code = "oauth_unavailable",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "сервер авторизации недоступен"
                );
                return Err(CoreError::from(OAuthError::Unavailable));
            }
            Err(super::TokenError::NotConfigured) => {
                tracing::warn!(
                    stage = "refresh",
                    error_code = "oauth_not_configured",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "Google OAuth не настроен"
                );
                return Err(CoreError::from(OAuthError::NotConfigured));
            }
            Err(super::TokenError::Protocol) => {
                tracing::warn!(
                    stage = "refresh",
                    error_code = "oauth_exchange_failed",
                    duration_ms = started.elapsed().as_millis() as u64,
                    "некорректный ответ token endpoint"
                );
                return Err(CoreError::from(OAuthError::ExchangeFailed));
            }
        };
        tracing::debug!(
            stage = "refresh",
            resource = resource.as_str(),
            duration_ms = started.elapsed().as_millis() as u64,
            "access token обновлён"
        );
        let mut cache_allowed = true;
        let mut scope_required = false;
        if resource == Resource::Gmail {
            match tokens.granted_scopes.as_deref() {
                Some(scopes) => {
                    let has_write = scopes
                        .iter()
                        .any(|scope| scope == GOOGLE_GMAIL_MODIFY_SCOPE);
                    let has_read = has_write
                        || scopes
                            .iter()
                            .any(|scope| scope == GOOGLE_GMAIL_READONLY_SCOPE);
                    if !has_read {
                        // Явный OIDC-only ответ: Gmail API такой токен отклонит.
                        // Разрешение снимается, токен не кэшируется.
                        self.accounts.clear_gmail_permission(account_id).await?;
                        cache_allowed = false;
                        scope_required = true;
                        tracing::warn!(
                            stage = "refresh",
                            error_code = "oauth_gmail_scope_required",
                            "после refresh нет Gmail scope; токен не кэшируется"
                        );
                    } else if permission_before == GmailPermission::ReadWrite && !has_write {
                        self.accounts.clear_gmail_permission(account_id).await?;
                        cache_allowed = false;
                        tracing::warn!(
                            stage = "refresh",
                            error_code = "oauth_gmail_write_scope_lost",
                            "подтверждённый Gmail write scope отсутствует после refresh"
                        );
                    }
                }
                None => {
                    // RFC 6749 §6: отсутствие scope при refresh означает, что
                    // набор прав не изменился. Подтверждённое ранее разрешение
                    // (ReadOnly/ReadWrite) сохраняется.
                }
            }
        }

        if let Some(new_refresh) = tokens.refresh_token.as_deref().filter(|t| !t.is_empty()) {
            self.rotate_refresh_token(
                account_id,
                record.oauth_status == OAuthStatus::ReauthRequired,
                &secret_ref,
                version,
                new_refresh,
                guard,
                resource,
                tokens.access_token.clone(),
                tokens.expires_at,
                cache_allowed,
            )
            .await?;
            if scope_required {
                return Err(CoreError::from(OAuthError::GmailScopeRequired));
            }
            // access token уже положен в кэш задачей ротации до отпускания блокировки
            // (если разрешение Gmail подтверждено).
            return Ok(tokens.access_token);
        }

        if scope_required {
            return Err(CoreError::from(OAuthError::GmailScopeRequired));
        }
        if record.oauth_status == OAuthStatus::ReauthRequired {
            let _ = self
                .accounts
                .set_oauth_status(account_id, OAuthStatus::Active)
                .await;
        }
        if cache_allowed {
            self.put_cache(
                account_id,
                resource,
                tokens.access_token.clone(),
                tokens.expires_at,
            );
        }
        drop(guard);
        Ok(tokens.access_token)
    }

    /// Безопасная ротация refresh token (docs/oauth-architecture.md §12.3).
    ///
    /// Задача `tokio::spawn` удерживает `guard` мьютекса аккаунта до конца:
    /// - отмена вызывающего будущего не отпускает блокировку и не прерывает
    ///   цепочку (задача продолжает работать до завершения);
    /// - пока задача не закончила, другой запрос не начнёт refresh со старым
    ///   refresh token и не прочитает устаревшую ссылку;
    /// - access token кладётся в кэш до отпускания блокировки, поэтому отмена
    ///   вызывающего запроса не приведёт к повторному refresh новым токеном.
    ///
    /// Порядок: перечитать строку (аккаунт мог быть удалён/изменён) → сохранить
    /// новый секрет → CAS по `oauth_secret_ref` и версии → кэш → удалить старый
    /// секрет (best-effort). При любом сбое до CAS новый секрет удаляется,
    /// старый и строка в SQLite остаются согласованными.
    #[allow(clippy::too_many_arguments)]
    async fn rotate_refresh_token(
        &self,
        account_id: &str,
        was_reauth: bool,
        old_secret_ref: &str,
        old_version: i64,
        new_refresh: &str,
        guard: OwnedMutexGuard<()>,
        resource: Resource,
        access_token: String,
        expires_at: Option<i64>,
        cache_access: bool,
    ) -> CoreResult<()> {
        let secrets = self.secrets.clone();
        let accounts = self.accounts.clone();
        let cache = self.cache.clone();
        let account_id = account_id.to_string();
        let old_secret_ref = old_secret_ref.to_string();
        let new_refresh = new_refresh.to_string();
        let task = tokio::spawn(async move {
            let _guard = guard;
            let new_version = old_version + 1;
            let new_secret_ref = oauth_secret_ref(&account_id, new_version);

            // 1. Перечитываем строку: аккаунт мог быть удалён или его ссылка
            //    уже изменена другой операцией.
            let current = match accounts.get(&account_id).await {
                Ok(Some(record)) => record,
                Ok(None) => {
                    cache_clear(&cache, &account_id);
                    return Err(CoreError::NotFound("аккаунт не найден".into()));
                }
                Err(err) => {
                    cache_clear(&cache, &account_id);
                    return Err(err);
                }
            };
            let matches = current.auth_kind == AuthKind::Oauth2
                && match current.oauth_secret_ref() {
                    Ok((secret_ref, version)) => {
                        secret_ref == old_secret_ref && version == old_version
                    }
                    Err(_) => false,
                };
            if !matches {
                cache_clear(&cache, &account_id);
                return Err(CoreError::from(OAuthError::Storage));
            }

            // 2. Сохраняем новый секрет. При ошибке старый не тронут.
            if secrets.set(&new_secret_ref, &new_refresh).is_err() {
                cache_clear(&cache, &account_id);
                return Err(CoreError::from(OAuthError::Storage));
            }

            // 3. Переключаем ссылку в SQLite (CAS по ссылке и версии).
            let switched = match accounts
                .switch_oauth_secret(
                    &account_id,
                    &old_secret_ref,
                    old_version,
                    &new_secret_ref,
                    new_version,
                )
                .await
            {
                Ok(switched) => switched,
                Err(err) => {
                    discard_new_secret(&secrets, &accounts, &account_id, &new_secret_ref).await;
                    cache_clear(&cache, &account_id);
                    return Err(err);
                }
            };
            if !switched {
                // Ссылку уже сменил другой писатель либо аккаунт удалён.
                // Если строка уже указывает на этот же ключ `v{n+1}` (гонку
                // выиграл другой писатель с той же версией), ключ не удаляем:
                // в нём валидный refresh token этого аккаунта, а удаление
                // оставило бы аккаунт без секрета.
                let current = accounts.get(&account_id).await;
                let still_referenced = matches!(
                    &current,
                    Ok(Some(record))
                        if record.oauth_secret_ref.as_deref() == Some(new_secret_ref.as_str())
                );
                if !still_referenced {
                    discard_new_secret(&secrets, &accounts, &account_id, &new_secret_ref).await;
                }
                cache_clear(&cache, &account_id);
                return match current {
                    Ok(None) => Err(CoreError::NotFound("аккаунт не найден".into())),
                    Ok(Some(_)) => Err(CoreError::from(OAuthError::Storage)),
                    Err(err) => Err(err),
                };
            }

            // 4. Кэшируем access token до отпускания блокировки, только если
            //    нужный scope подтверждён (OIDC-only токен в кэш не попадает).
            if cache_access {
                cache_put(&cache, &account_id, resource, access_token, expires_at);
            } else {
                cache_clear(&cache, &account_id);
            }

            // 5. Старый секрет удаляется только после подтверждения переключения.
            // При сбое ключ ставится в очередь: иначе старый refresh token
            // остался бы в SecretStore навсегда без возможности повтора.
            if let Err(err) = secrets.delete(&old_secret_ref) {
                tracing::warn!(error = %err, "не удалось удалить старый OAuth-секрет после ротации");
                if let Err(err) = accounts
                    .enqueue_secret_deletion(&old_secret_ref, &account_id, now_unix())
                    .await
                {
                    tracing::warn!(error = %err, "не удалось поставить старый OAuth-секрет в очередь удаления");
                }
            }

            if was_reauth {
                let _ = accounts
                    .set_oauth_status(&account_id, OAuthStatus::Active)
                    .await;
            }
            Ok(())
        });
        task.await
            .map_err(|_| CoreError::from(OAuthError::Storage))?
    }
}

/// Удаляет новый секрет, который не стал активным. Сбой удаления не должен
/// маскировать исходную ошибку; ключ ставится в очередь удаления, в лог
/// уходит только категория ошибки.
async fn discard_new_secret(
    secrets: &Arc<dyn SecretStore>,
    accounts: &AccountRepo,
    account_id: &str,
    secret_ref: &str,
) {
    if let Err(err) = secrets.delete(secret_ref) {
        tracing::warn!(error = %err, "не удалось удалить неиспользованный OAuth-секрет");
        if let Err(err) = accounts
            .enqueue_secret_deletion(secret_ref, account_id, now_unix())
            .await
        {
            tracing::warn!(error = %err, "не удалось поставить неиспользованный OAuth-секрет в очередь удаления");
        }
    }
}

/// Результат проверки состояния секрета при удалении аккаунта.
/// Удаляется только секрет известного типа (OAuth), ключ которого принадлежит
/// этому аккаунту; неизвестные/чужие ссылки не удаляются автоматически.
pub fn deletable_oauth_secret(record: &AccountRecord) -> CoreResult<Option<String>> {
    if record.auth_kind != AuthKind::Oauth2 {
        return Ok(None);
    }
    let (secret_ref, version) = record.oauth_secret_ref()?;
    if !is_owned_oauth_secret_ref(&record.id, secret_ref, version) {
        return Err(CoreError::Integrity(
            "oauth_secret_ref не принадлежит аккаунту".into(),
        ));
    }
    Ok(Some(secret_ref.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_refs_are_versioned_per_account() {
        assert_eq!(oauth_secret_ref("acc-1", 1), "rustmail-oauth:acc-1:v1");
        assert_ne!(oauth_secret_ref("acc-1", 2), oauth_secret_ref("acc-2", 2));
        assert!(!oauth_secret_ref("acc-1", 1).starts_with("rustmail-smtp:"));
    }
}
