//! Прикладная цепочка Google OAuth: compile-time конфигурация (Client ID и
//! Client Secret встроены при сборке) → запуск входа в `OAuthService` →
//! системный браузер → одно активное ожидание callback.
//!
//! Протокол OAuth живёт в `rustmail-core`; здесь только состояние попытки,
//! отмена по её идентификатору и безопасное событие результата без токенов.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rustmail_core::error::{CoreError, CoreResult, OAuthError};
use rustmail_core::services::oauth::flow::{ConnectedAccount, OAuthService};
use rustmail_core::services::oauth::OAuthBackend;
use serde::Serialize;
use tokio::sync::{oneshot, Mutex};

/// Имя Tauri-события о завершении попытки входа (payload — `GoogleLoginFinished`).
pub const GOOGLE_LOGIN_EVENT: &str = "google-login-finished";

/// Фабрика сервиса: бэкенд уже несёт compile-time конфигурацию.
pub type OAuthServiceFactory<B> = Arc<dyn Fn() -> CoreResult<OAuthService<B>> + Send + Sync>;

/// Открывает authorization URL в системном браузере. Продакшн-реализация
/// проверяет URL по узкому allowlist Google; ошибка возвращается без URL.
pub type BrowserOpener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Получатель безопасного события о завершении попытки.
pub type LoginNotifier = Arc<dyn Fn(GoogleLoginFinished) + Send + Sync>;

/// Результат запуска: номер попытки для отмены. Токенов и authorization URL
/// здесь нет.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleLoginStarted {
    pub attempt_id: u64,
}

/// Безопасное событие завершения попытки. Токенов, authorization code и URL
/// здесь нет; для ошибок — только код и человекочитаемое сообщение.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleLoginFinished {
    pub attempt_id: u64,
    pub status: &'static str,
    pub account_id: Option<String>,
    pub email: Option<String>,
    pub code: Option<&'static str>,
    pub message: Option<String>,
}

struct ActiveAttempt {
    id: u64,
    cancel: Option<oneshot::Sender<()>>,
}

pub struct GoogleLoginController<B: OAuthBackend + 'static> {
    factory: OAuthServiceFactory<B>,
    opener: BrowserOpener,
    notifier: LoginNotifier,
    active: Arc<Mutex<Option<ActiveAttempt>>>,
    next_id: AtomicU64,
}

impl<B: OAuthBackend + 'static> GoogleLoginController<B> {
    pub fn new(
        factory: OAuthServiceFactory<B>,
        opener: BrowserOpener,
        notifier: LoginNotifier,
    ) -> Self {
        Self {
            factory,
            opener,
            notifier,
            active: Arc::new(Mutex::new(None)),
            next_id: AtomicU64::new(0),
        }
    }

    pub async fn start(&self) -> CoreResult<GoogleLoginStarted> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err(CoreError::OAuth(OAuthError::InProgress));
        }
        let service = (self.factory)()?;
        let start = service.begin_gmail().await?;

        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (cancel_tx, cancel_rx) = oneshot::channel();
        *active = Some(ActiveAttempt {
            id,
            cancel: Some(cancel_tx),
        });

        let authorization_url = start.authorization_url.clone();
        if let Err(err) = (self.opener)(&authorization_url) {
            tracing::warn!(error = %err, "не удалось открыть браузер для OAuth");
            *active = None;
            return Err(CoreError::OAuth(OAuthError::OpenFailed));
        }
        drop(active);

        let active_slot = Arc::clone(&self.active);
        let notifier = Arc::clone(&self.notifier);
        tokio::spawn(async move {
            let result = service.finish_gmail(start, cancel_rx).await;
            let finished = finished_event(id, result);
            {
                let mut slot = active_slot.lock().await;
                if slot.as_ref().is_some_and(|attempt| attempt.id == id) {
                    *slot = None;
                }
            }
            notifier(finished);
        });

        Ok(GoogleLoginStarted { attempt_id: id })
    }

    /// Инкрементальное согласие Gmail для существующего Google-аккаунта.
    /// Завершается событием `google-login-finished` с тем же `account_id`.
    pub async fn start_consent(&self, account_id: String) -> CoreResult<GoogleLoginStarted> {
        self.start_consent_with_mode(account_id, false).await
    }

    pub async fn start_write_consent(&self, account_id: String) -> CoreResult<GoogleLoginStarted> {
        self.start_consent_with_mode(account_id, true).await
    }

    async fn start_consent_with_mode(
        &self,
        account_id: String,
        write: bool,
    ) -> CoreResult<GoogleLoginStarted> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err(CoreError::OAuth(OAuthError::InProgress));
        }
        let service = (self.factory)()?;
        let start = if write {
            service.begin_gmail_write_consent(&account_id).await?
        } else {
            service.begin_gmail_consent(&account_id).await?
        };

        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (cancel_tx, cancel_rx) = oneshot::channel();
        *active = Some(ActiveAttempt {
            id,
            cancel: Some(cancel_tx),
        });

        let authorization_url = start.authorization_url.clone();
        if let Err(err) = (self.opener)(&authorization_url) {
            tracing::warn!(error = %err, "не удалось открыть браузер для OAuth");
            *active = None;
            return Err(CoreError::OAuth(OAuthError::OpenFailed));
        }
        drop(active);

        let active_slot = Arc::clone(&self.active);
        let notifier = Arc::clone(&self.notifier);
        tokio::spawn(async move {
            let result = service
                .finish_gmail_reauth(&account_id, start, cancel_rx)
                .await;
            let finished = finished_event(id, result);
            {
                let mut slot = active_slot.lock().await;
                if slot.as_ref().is_some_and(|attempt| attempt.id == id) {
                    *slot = None;
                }
            }
            notifier(finished);
        });

        Ok(GoogleLoginStarted { attempt_id: id })
    }

    /// Отменяет попытку только с указанным номером. Чужой или устаревший
    /// номер не отменяет текущую попытку.
    pub async fn cancel(&self, attempt_id: u64) -> bool {
        let mut active = self.active.lock().await;
        match active.as_mut() {
            Some(attempt) if attempt.id == attempt_id => {
                if let Some(cancel) = attempt.cancel.take() {
                    let _ = cancel.send(());
                }
                true
            }
            _ => false,
        }
    }
}

fn finished_event(attempt_id: u64, result: CoreResult<ConnectedAccount>) -> GoogleLoginFinished {
    match result {
        Ok(ConnectedAccount { account_id, email }) => GoogleLoginFinished {
            attempt_id,
            status: "connected",
            account_id: Some(account_id),
            email: Some(email),
            code: None,
            message: None,
        },
        Err(CoreError::OAuth(OAuthError::Cancelled)) => GoogleLoginFinished {
            attempt_id,
            status: "cancelled",
            account_id: None,
            email: None,
            code: Some(OAuthError::Cancelled.code()),
            message: Some("Вход отменён".to_string()),
        },
        Err(CoreError::OAuth(OAuthError::Denied)) => GoogleLoginFinished {
            attempt_id,
            status: "cancelled",
            account_id: None,
            email: None,
            code: Some(OAuthError::Denied.code()),
            message: Some("Доступ не предоставлен".to_string()),
        },
        Err(err) => {
            let command = crate::commands::CommandError::from(err);
            GoogleLoginFinished {
                attempt_id,
                status: "error",
                account_id: None,
                email: None,
                code: Some(command.code),
                message: Some(command.message),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use rustmail_core::adapters::sqlite::{AccountRepo, SettingsRepo};
    use rustmail_core::adapters::MemorySecretStore;
    use rustmail_core::db::SqlitePool;
    use rustmail_core::domain::account::AuthKind;
    use rustmail_core::ports::SecretStore;
    use rustmail_core::services::oauth::flow::OAuthService;
    use rustmail_core::services::oauth::token_manager::oauth_secret_ref;
    use rustmail_core::services::oauth::{
        BoxFuture, TokenError, TokenFailure, TokenSet, UserIdentity,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;

    const CLIENT_ID: &str = "1234567890-testclient.apps.googleusercontent.com";
    const ACCESS_TOKEN: &str = "access-token-must-not-leak";
    const REFRESH_TOKEN: &str = "refresh-token-must-not-leak";

    struct FakeBackend {
        client_id: &'static str,
        exchange: std::sync::Mutex<Option<Result<TokenSet, TokenError>>>,
    }

    impl Default for FakeBackend {
        fn default() -> Self {
            Self {
                client_id: CLIENT_ID,
                exchange: std::sync::Mutex::new(None),
            }
        }
    }

    impl FakeBackend {
        fn with_exchange(result: Result<TokenSet, TokenError>) -> Self {
            Self {
                client_id: CLIENT_ID,
                exchange: std::sync::Mutex::new(Some(result)),
            }
        }

        fn not_configured() -> Self {
            Self {
                client_id: "",
                exchange: std::sync::Mutex::new(None),
            }
        }
    }

    impl OAuthBackend for FakeBackend {
        fn client_id(&self) -> &str {
            self.client_id
        }

        fn exchange_code<'a>(
            &'a self,
            _code: &'a str,
            _verifier: &'a str,
            _redirect_uri: &'a str,
        ) -> BoxFuture<'a, Result<TokenSet, TokenFailure>> {
            let result = self
                .exchange
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Err(TokenError::Protocol));
            Box::pin(async move { result.map_err(TokenFailure::from) })
        }

        fn refresh<'a>(
            &'a self,
            _refresh_token: &'a str,
        ) -> BoxFuture<'a, Result<TokenSet, TokenError>> {
            Box::pin(async { Err(TokenError::InvalidGrant) })
        }

        fn user_identity<'a>(
            &'a self,
            _access_token: &'a str,
        ) -> BoxFuture<'a, Result<UserIdentity, TokenFailure>> {
            Box::pin(async {
                Ok(UserIdentity {
                    subject: "google-sub-42".to_string(),
                    email: "user@example.com".to_string(),
                })
            })
        }
    }

    struct TestEnv {
        dir: PathBuf,
        pool: SqlitePool,
        secrets: Arc<MemorySecretStore>,
        accounts: AccountRepo,
        tx: mpsc::UnboundedSender<GoogleLoginFinished>,
        rx: mpsc::UnboundedReceiver<GoogleLoginFinished>,
        opened: Arc<std::sync::Mutex<Vec<String>>>,
        opener_fails: Arc<AtomicBool>,
    }

    impl TestEnv {
        async fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "rustmail-app-oauth-{name}-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let db_path = dir.join("rustmail.db");
            let pool = rustmail_core::db::open_and_migrate(&db_path).await.unwrap();
            let secrets = Arc::new(MemorySecretStore::new());
            let accounts = AccountRepo::new(pool.clone());
            let (tx, rx) = mpsc::unbounded_channel();
            Self {
                dir,
                pool,
                secrets,
                accounts,
                tx,
                rx,
                opened: Arc::new(std::sync::Mutex::new(Vec::new())),
                opener_fails: Arc::new(AtomicBool::new(false)),
            }
        }

        fn controller(&self, backend: Arc<FakeBackend>) -> GoogleLoginController<FakeBackend> {
            let accounts = self.accounts.clone();
            let secrets: Arc<dyn SecretStore> = self.secrets.clone();
            let factory: OAuthServiceFactory<FakeBackend> = Arc::new(move || {
                Ok(OAuthService::new(
                    Arc::clone(&backend),
                    accounts.clone(),
                    secrets.clone(),
                ))
            });
            let opened = Arc::clone(&self.opened);
            let opener_fails = Arc::clone(&self.opener_fails);
            let opener: BrowserOpener = Arc::new(move |url: &str| {
                if opener_fails.load(Ordering::SeqCst) {
                    return Err("browser unavailable".to_string());
                }
                opened.lock().unwrap().push(url.to_string());
                Ok(())
            });
            let tx = self.tx.clone();
            let notifier: LoginNotifier = Arc::new(move |event| {
                let _ = tx.send(event);
            });
            GoogleLoginController::new(factory, opener, notifier)
        }

        async fn next_event(&mut self) -> GoogleLoginFinished {
            tokio::time::timeout(Duration::from_secs(10), self.rx.recv())
                .await
                .expect("событие OAuth не пришло вовремя")
                .expect("канал событий закрыт")
        }

        fn last_opened_url(&self) -> String {
            self.opened.lock().unwrap().last().cloned().unwrap()
        }

        async fn account_count(&self) -> usize {
            self.accounts.list().await.unwrap().len()
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ok_tokens() -> TokenSet {
        TokenSet {
            access_token: ACCESS_TOKEN.to_string(),
            refresh_token: Some(REFRESH_TOKEN.to_string()),
            granted_scopes: None,
            expires_at: None,
        }
    }

    async fn send_callback(redirect_uri: &str, query: &str) {
        let authority = redirect_uri
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_string();
        let mut stream = tokio::net::TcpStream::connect(&authority).await.unwrap();
        let request = format!(
            "GET /callback?{query} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response).await;
    }

    fn query_param(url: &url::Url, name: &str) -> String {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.to_string())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn start_without_compiled_config_is_rejected_before_opening_browser() {
        let env = TestEnv::new("no-config").await;
        let controller = env.controller(Arc::new(FakeBackend::not_configured()));
        let err = controller.start().await.unwrap_err();
        assert!(matches!(err, CoreError::OAuth(OAuthError::NotConfigured)));
        let command = crate::commands::CommandError::from(err);
        assert_eq!(command.code, "oauth_not_configured");
        assert!(env.opened.lock().unwrap().is_empty());
        assert_eq!(env.account_count().await, 0);
    }

    #[tokio::test]
    async fn successful_login_creates_account_and_emits_only_safe_fields() {
        let mut env = TestEnv::new("success").await;
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));

        let started = controller.start().await.unwrap();
        let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
        assert_eq!(auth_url.scheme(), "https");
        assert_eq!(auth_url.host_str(), Some("accounts.google.com"));
        assert_eq!(query_param(&auth_url, "client_id"), CLIENT_ID);
        assert_eq!(query_param(&auth_url, "response_type"), "code");
        assert_eq!(query_param(&auth_url, "code_challenge_method"), "S256");
        assert_eq!(query_param(&auth_url, "prompt"), "select_account consent");
        assert!(!query_param(&auth_url, "code_challenge").is_empty());
        let scopes: Vec<String> = query_param(&auth_url, "scope")
            .split(' ')
            .map(str::to_string)
            .collect();
        assert_eq!(
            scopes,
            vec![
                "openid",
                "email",
                "profile",
                "https://www.googleapis.com/auth/gmail.readonly"
            ]
        );
        let redirect_uri = query_param(&auth_url, "redirect_uri");
        assert!(redirect_uri.starts_with("http://127.0.0.1:"));
        assert!(redirect_uri.ends_with("/callback"));
        let state = query_param(&auth_url, "state");
        assert!(!state.is_empty());

        send_callback(&redirect_uri, &format!("code=auth-code-1&state={state}")).await;
        let event = env.next_event().await;
        assert_eq!(event.attempt_id, started.attempt_id);
        assert_eq!(event.status, "connected");
        assert_eq!(event.email.as_deref(), Some("user@example.com"));
        assert!(event.code.is_none());

        let records = env.accounts.list().await.unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.auth_kind, AuthKind::Oauth2);
        assert_eq!(record.oauth_subject.as_deref(), Some("google-sub-42"));
        let account_id = event.account_id.clone().unwrap();
        assert_eq!(record.id, account_id);
        let stored = env
            .secrets
            .get(&oauth_secret_ref(&account_id, 1))
            .unwrap()
            .unwrap();
        assert_eq!(stored, REFRESH_TOKEN);

        let payload = serde_json::to_string(&event).unwrap();
        assert!(!payload.contains(ACCESS_TOKEN));
        assert!(!payload.contains(REFRESH_TOKEN));
        assert!(!payload.contains("auth-code-1"));
        assert!(!payload.contains("accounts.google.com"));
    }

    #[tokio::test]
    async fn cancel_stops_only_the_matching_attempt_and_closes_listener() {
        let mut env = TestEnv::new("cancel").await;
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));

        let first = controller.start().await.unwrap();
        let redirect_uri = query_param(
            &url::Url::parse(&env.last_opened_url()).unwrap(),
            "redirect_uri",
        );
        let authority = redirect_uri
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_string();

        assert!(!controller.cancel(first.attempt_id + 100).await);
        let err = controller.start().await.unwrap_err();
        assert!(matches!(err, CoreError::OAuth(OAuthError::InProgress)));

        assert!(controller.cancel(first.attempt_id).await);
        let event = env.next_event().await;
        assert_eq!(event.attempt_id, first.attempt_id);
        assert_eq!(event.status, "cancelled");
        assert_eq!(event.code, Some("oauth_cancelled"));
        assert_eq!(env.account_count().await, 0);
        assert!(env.secrets.is_empty());
        assert!(
            tokio::net::TcpStream::connect(&authority).await.is_err(),
            "loopback listener остался активным после отмены"
        );

        let second = controller.start().await.unwrap();
        assert!(second.attempt_id > first.attempt_id);
        let redirect_uri = query_param(
            &url::Url::parse(&env.last_opened_url()).unwrap(),
            "redirect_uri",
        );
        let state = query_param(&url::Url::parse(&env.last_opened_url()).unwrap(), "state");
        send_callback(&redirect_uri, &format!("code=code-2&state={state}")).await;
        let event = env.next_event().await;
        assert_eq!(event.attempt_id, second.attempt_id);
        assert_eq!(event.status, "connected");
        assert_eq!(env.account_count().await, 1);
    }

    #[tokio::test]
    async fn user_denial_leaves_no_account_or_secret() {
        let mut env = TestEnv::new("denied").await;
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));

        controller.start().await.unwrap();
        let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
        let redirect_uri = query_param(&auth_url, "redirect_uri");
        let state = query_param(&auth_url, "state");
        send_callback(&redirect_uri, &format!("error=access_denied&state={state}")).await;

        let event = env.next_event().await;
        assert_eq!(event.status, "cancelled");
        assert_eq!(event.code, Some("oauth_denied"));
        assert!(event.account_id.is_none());
        assert_eq!(env.account_count().await, 0);
        assert!(env.secrets.is_empty());
    }

    #[tokio::test]
    async fn callback_error_and_state_mismatch_fail_without_partial_state() {
        for (index, bad_state) in [false, true].into_iter().enumerate() {
            let mut env = TestEnv::new(&format!("cb-error-{index}")).await;
            let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));
            controller.start().await.unwrap();
            let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
            let redirect_uri = query_param(&auth_url, "redirect_uri");
            let (query, expected_code) = if bad_state {
                let wrong = "wrong-state";
                (format!("code=code-x&state={wrong}"), "oauth_state_mismatch")
            } else {
                let state = query_param(&auth_url, "state");
                (format!("state={state}"), "oauth_callback_invalid")
            };
            send_callback(&redirect_uri, &query).await;
            let event = env.next_event().await;
            assert_eq!(event.status, "error");
            assert_eq!(event.code, Some(expected_code));
            assert_eq!(env.account_count().await, 0);
            assert!(env.secrets.is_empty());
        }
    }

    #[tokio::test]
    async fn browser_open_failure_releases_attempt_and_listener() {
        let mut env = TestEnv::new("open-fail").await;
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));
        env.opener_fails.store(true, Ordering::SeqCst);

        let err = controller.start().await.unwrap_err();
        assert!(matches!(err, CoreError::OAuth(OAuthError::OpenFailed)));
        assert_eq!(env.account_count().await, 0);
        assert!(env.secrets.is_empty());
        assert!(env.rx.try_recv().is_err());

        env.opener_fails.store(false, Ordering::SeqCst);
        let restarted = controller.start().await;
        assert!(
            restarted.is_ok(),
            "после ошибки браузера новая попытка должна запускаться"
        );
    }

    #[tokio::test]
    async fn exchange_failure_leaves_no_account_or_secret_and_releases_attempt() {
        let mut env = TestEnv::new("exchange-fail").await;
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Err(
            TokenError::Protocol,
        ))));
        controller.start().await.unwrap();
        let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
        let redirect_uri = query_param(&auth_url, "redirect_uri");
        let state = query_param(&auth_url, "state");
        send_callback(&redirect_uri, &format!("code=code-y&state={state}")).await;

        let event = env.next_event().await;
        assert_eq!(event.status, "error");
        assert_eq!(event.code, Some("oauth_exchange_failed"));
        assert_eq!(env.account_count().await, 0);
        assert!(env.secrets.is_empty());

        let retry = controller.start().await.unwrap();
        let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
        assert!(!query_param(&auth_url, "state").is_empty());
        assert!(controller.cancel(retry.attempt_id).await);
        let event = env.next_event().await;
        assert_eq!(event.attempt_id, retry.attempt_id);
        assert_eq!(event.status, "cancelled");
    }

    #[tokio::test]
    async fn legacy_sqlite_client_id_is_ignored_and_left_untouched() {
        let mut env = TestEnv::new("legacy-setting").await;
        let settings = SettingsRepo::new(env.pool.clone());
        settings
            .set_many(&[
                (
                    "oauth.google.client_id",
                    "legacy-id.apps.googleusercontent.com",
                ),
                ("privacy.auto_load_images", "true"),
            ])
            .await
            .unwrap();
        let controller = env.controller(Arc::new(FakeBackend::with_exchange(Ok(ok_tokens()))));

        let started = controller.start().await.unwrap();
        let auth_url = url::Url::parse(&env.last_opened_url()).unwrap();
        // Authorization URL несёт client ID сборки, а не значение из SQLite.
        assert_eq!(query_param(&auth_url, "client_id"), CLIENT_ID);
        let redirect_uri = query_param(&auth_url, "redirect_uri");
        let state = query_param(&auth_url, "state");
        send_callback(&redirect_uri, &format!("code=code-legacy&state={state}")).await;
        let event = env.next_event().await;
        assert_eq!(event.attempt_id, started.attempt_id);
        assert_eq!(event.status, "connected");
        assert_eq!(env.account_count().await, 1);
        assert!(!env.secrets.is_empty());

        assert_eq!(
            settings
                .get("oauth.google.client_id")
                .await
                .unwrap()
                .as_deref(),
            Some("legacy-id.apps.googleusercontent.com")
        );
        assert_eq!(
            settings
                .get("privacy.auto_load_images")
                .await
                .unwrap()
                .as_deref(),
            Some("true")
        );
    }
}
