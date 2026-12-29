//! Google OAuth 2.0 Desktop Client на библиотеке `oauth2` 5.0.0.
//!
//! Authorization Code Flow + PKCE S256, без встроенного WebView. `client_secret`
//! Desktop-клиента задаётся при сборке (`RUSTMAIL_GOOGLE_CLIENT_SECRET`) и
//! передаётся в token request в теле формы (`AuthType::RequestBody`): Google
//! требует его даже для Desktop-клиента. Вся протокольная часть (PKCE, state,
//! разбор ответов и ошибок) выполняется библиотекой; здесь — конфигурация
//! Google и адаптация ошибок.

use oauth2::basic::{BasicClient, BasicErrorResponseType};
use oauth2::{
    AuthType, AuthUrl, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, Scope,
    StandardErrorResponse, TokenResponse, TokenUrl,
};

type GoogleClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

use super::http_client::{
    is_json_content_type, is_retryable_status, sanitize_oauth_code, sanitize_oauth_description,
    OAuthHttpError, RustmailOAuthHttp,
};
use super::provider::{
    compiled_google_client_config, validate_client_id, validate_client_secret, GoogleClientConfig,
    GOOGLE_AUTH_URL, GOOGLE_GMAIL_READONLY_SCOPE, GOOGLE_SCOPES, GOOGLE_TOKEN_URL,
    GOOGLE_USERINFO_URL,
};
use super::{
    BoxFuture, OAuthBackend, TokenDiagnostics, TokenError, TokenFailure, TokenSet, UserIdentity,
};
use crate::adapters::https::{self, FormPostError, FormPostResponse, RootCertStore};
use crate::error::{CoreError, CoreResult};

/// Результат начала авторизации: URL для системного браузера и секреты,
/// которые остаются только в памяти процесса до обмена кода.
pub struct AuthorizationStart {
    pub authorization_url: String,
    pub csrf_state: String,
    pub pkce_verifier: String,
}

impl std::fmt::Debug for AuthorizationStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizationStart")
            .field("authorization_url", &"<redacted>")
            .field("csrf_state", &"<redacted>")
            .field("pkce_verifier", &"<redacted>")
            .finish()
    }
}

fn build_client(client_id: &str, redirect_uri: &str, token_url: &str) -> CoreResult<GoogleClient> {
    let auth_url = AuthUrl::new(GOOGLE_AUTH_URL.to_string())
        .map_err(|_| CoreError::Invalid("некорректный OAuth auth URL".into()))?;
    let token_url = TokenUrl::new(token_url.to_string())
        .map_err(|_| CoreError::Invalid("некорректный OAuth token URL".into()))?;
    let redirect = RedirectUrl::new(redirect_uri.to_string())
        .map_err(|_| CoreError::Invalid("некорректный redirect URI".into()))?;
    Ok(BasicClient::new(ClientId::new(client_id.to_string()))
        .set_auth_uri(auth_url)
        .set_token_uri(token_url)
        .set_redirect_uri(redirect))
}

/// Клиент для token endpoint: `client_id` и `client_secret` передаются
/// параметрами тела формы (`AuthType::RequestBody`), как требует Google.
/// HTTP Basic не используется: адаптер `RustmailOAuthHttp` отправляет только
/// POST формы и не переносит заголовок `Authorization`.
fn build_token_client(
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    token_url: &str,
) -> CoreResult<GoogleClient> {
    Ok(build_client(client_id, redirect_uri, token_url)?
        .set_client_secret(ClientSecret::new(client_secret.to_string()))
        .set_auth_type(AuthType::RequestBody))
}

/// Собирает authorization URL: PKCE S256 и случайный state — из библиотеки.
/// `access_type=offline` и `prompt=consent` нужны Google для выдачи refresh token;
/// `prompt=select_account` заставляет Google показать выбор аккаунта при каждом входе.
pub fn begin_authorization(
    client_id: &str,
    redirect_uri: &str,
    token_url: &str,
) -> CoreResult<AuthorizationStart> {
    begin_authorization_with_gmail(client_id, redirect_uri, token_url, false)
}

/// При `gmail_scope = true` запрашивает полный набор OIDC + `gmail.readonly`.
/// Параметр `include_granted_scopes=true` остаётся в read-only URL, но Desktop
/// flow не полагается на incremental authorization: выданные права проверяются
/// по ответу token endpoint. Write-flow использует отдельный полный запрос.
pub fn begin_authorization_with_gmail(
    client_id: &str,
    redirect_uri: &str,
    token_url: &str,
    gmail_scope: bool,
) -> CoreResult<AuthorizationStart> {
    begin_authorization_for_gmail_access(
        client_id,
        redirect_uri,
        token_url,
        gmail_scope.then_some(GOOGLE_GMAIL_READONLY_SCOPE),
        gmail_scope,
    )
}

/// Полный повторный запрос OIDC + gmail.modify для Desktop App.
pub fn begin_authorization_for_gmail_access(
    client_id: &str,
    redirect_uri: &str,
    token_url: &str,
    gmail_scope: Option<&str>,
    include_granted_scopes: bool,
) -> CoreResult<AuthorizationStart> {
    let client = build_client(client_id, redirect_uri, token_url)?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let scopes: Vec<String> = GOOGLE_SCOPES
        .iter()
        .copied()
        .chain(gmail_scope)
        .map(str::to_string)
        .collect();
    let mut request = client
        .authorize_url(CsrfToken::new_random)
        .add_scopes(scopes.iter().map(|scope| Scope::new(scope.clone())))
        .set_pkce_challenge(challenge)
        .add_extra_param("access_type", "offline")
        .add_extra_param("prompt", "select_account consent");
    if include_granted_scopes {
        request = request.add_extra_param("include_granted_scopes", "true");
    }
    let (auth_url, csrf_state) = request.url();
    Ok(AuthorizationStart {
        authorization_url: auth_url.to_string(),
        csrf_state: csrf_state.secret().clone(),
        pkce_verifier: verifier.secret().clone(),
    })
}

fn category_for_oauth_error(code: Option<&str>) -> &'static str {
    match code {
        Some("invalid_grant") => "invalid_grant",
        Some("invalid_client") => "invalid_client",
        Some("invalid_request") => "invalid_request",
        Some("unauthorized_client") => "unauthorized_client",
        Some("unsupported_grant_type") => "unsupported_grant_type",
        Some("invalid_scope") => "invalid_scope",
        Some("access_denied") => "access_denied",
        Some(_) => "oauth_error",
        None => "protocol",
    }
}

fn failure_from_oauth_error(
    http_status: Option<u16>,
    oauth_error: Option<String>,
    description: Option<String>,
) -> TokenFailure {
    let category = category_for_oauth_error(oauth_error.as_deref());
    let kind = match oauth_error.as_deref() {
        Some("invalid_grant") => TokenError::InvalidGrant,
        Some("access_denied") => TokenError::Denied,
        _ => TokenError::Protocol,
    };
    TokenFailure {
        kind,
        diagnostics: Some(TokenDiagnostics {
            category,
            http_status,
            oauth_error,
            description,
        }),
    }
}

/// Классификация ошибок обмена кода.
///
/// Тело ответа, код авторизации, access/refresh token, PKCE verifier и URL
/// никогда не попадают в результат: наружу уходят только категория
/// `TokenError` и безопасная диагностика (HTTP status, код OAuth-ошибки,
/// короткое описание Google).
pub fn map_exchange_error(
    err: RequestTokenError<OAuthHttpError, StandardErrorResponse<BasicErrorResponseType>>,
) -> TokenFailure {
    match err {
        RequestTokenError::ServerResponse(response) => {
            let code = sanitize_oauth_code(response.error().as_ref());
            let description = response
                .error_description()
                .and_then(|value| sanitize_oauth_description(value));
            failure_from_oauth_error(None, code, description)
        }
        RequestTokenError::Request(err) => match err {
            OAuthHttpError::Rejected {
                status,
                error,
                description,
            } => failure_from_oauth_error(Some(status), error, description),
            OAuthHttpError::InvalidErrorResponse(status) => TokenDiagnostics {
                http_status: Some(status),
                ..TokenDiagnostics::category("invalid_response")
            }
            .failure(TokenError::Protocol),
            OAuthHttpError::RetryableStatus(status) => TokenDiagnostics {
                http_status: Some(status),
                ..TokenDiagnostics::category("http_status")
            }
            .failure(TokenError::Unavailable),
            OAuthHttpError::Transport(FormPostError::Timeout) => {
                TokenDiagnostics::category("timeout").failure(TokenError::Unavailable)
            }
            OAuthHttpError::Transport(
                FormPostError::Resolve
                | FormPostError::Connect
                | FormPostError::Tls
                | FormPostError::Io,
            ) => TokenDiagnostics::category("network").failure(TokenError::Unavailable),
            OAuthHttpError::Transport(_) | OAuthHttpError::UnexpectedContentType => {
                TokenDiagnostics::category("invalid_response").failure(TokenError::Protocol)
            }
        },
        RequestTokenError::Parse(_, _) => {
            TokenDiagnostics::category("invalid_response").failure(TokenError::Protocol)
        }
        RequestTokenError::Other(_) => {
            TokenDiagnostics::category("protocol").failure(TokenError::Protocol)
        }
    }
}

/// Классификация ошибок refresh/userinfo (без диагностики): наружу уходит
/// только категория `TokenError`.
pub fn map_token_error(
    err: RequestTokenError<OAuthHttpError, StandardErrorResponse<BasicErrorResponseType>>,
) -> TokenError {
    map_exchange_error(err).kind
}

const MAX_SUBJECT_LEN: usize = 255;
const MAX_EMAIL_LEN: usize = 254;

fn valid_subject(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SUBJECT_LEN
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn valid_email(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_EMAIL_LEN
        && value.contains('@')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

/// Разбор ответа OIDC userinfo. Идентичность считается подтверждённой только
/// при успешном 2xx-статусе, JSON-ответе, непустом `sub` и `email_verified == true`.
/// ID token здесь не используется: `sub` и `email` берутся из userinfo по TLS
/// с access token, выданным token endpoint.
pub fn parse_userinfo_reply(reply: &FormPostResponse) -> Result<UserIdentity, TokenError> {
    if reply.status == 401 || reply.status == 403 {
        return Err(TokenError::Protocol);
    }
    if is_retryable_status(reply.status) {
        return Err(TokenError::Unavailable);
    }
    if !(200..300).contains(&reply.status) {
        return Err(TokenError::Protocol);
    }
    if !is_json_content_type(reply.content_type.as_deref()) {
        return Err(TokenError::Protocol);
    }
    let json: serde_json::Value =
        serde_json::from_slice(&reply.body).map_err(|_| TokenError::Protocol)?;
    let subject = json
        .get("sub")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| valid_subject(value))
        .ok_or(TokenError::Protocol)?;
    let email = json
        .get("email")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| valid_email(value))
        .ok_or(TokenError::Protocol)?;
    if json.get("email_verified").and_then(|value| value.as_bool()) != Some(true) {
        return Err(TokenError::Protocol);
    }
    Ok(UserIdentity {
        subject: subject.to_string(),
        email: email.to_string(),
    })
}

fn map_userinfo_transport_failure(err: FormPostError) -> TokenFailure {
    match err {
        FormPostError::Timeout => {
            TokenDiagnostics::category("timeout").failure(TokenError::Unavailable)
        }
        FormPostError::Resolve
        | FormPostError::Connect
        | FormPostError::Tls
        | FormPostError::Io => {
            TokenDiagnostics::category("network").failure(TokenError::Unavailable)
        }
        _ => TokenDiagnostics::category("invalid_response").failure(TokenError::Protocol),
    }
}

fn to_token_set(
    response: oauth2::StandardTokenResponse<
        oauth2::EmptyExtraTokenFields,
        oauth2::basic::BasicTokenType,
    >,
) -> TokenSet {
    let expires_at = response
        .expires_in()
        .map(|duration| super::now_unix() + duration.as_secs() as i64);
    TokenSet {
        access_token: response.access_token().secret().clone(),
        refresh_token: response.refresh_token().map(|token| token.secret().clone()),
        granted_scopes: response.scopes().map(|scopes| {
            scopes
                .iter()
                .map(|scope| scope.as_ref().to_string())
                .collect()
        }),
        expires_at,
    }
}

/// Состояние разрешения без вывода полного списка scopes.
fn gmail_readonly_scope_state(scopes: Option<&Vec<Scope>>) -> &'static str {
    match scopes {
        None => "not_returned",
        Some(scopes)
            if scopes
                .iter()
                .any(|scope| scope.as_ref() == GOOGLE_GMAIL_READONLY_SCOPE) =>
        {
            "present"
        }
        Some(_) => "absent",
    }
}

/// Продакшн-бэкенд Google: `oauth2::BasicClient` + `RustmailOAuthHttp`.
pub struct GoogleOAuth {
    client_id: String,
    client_secret: String,
    token_url: String,
    userinfo_url: String,
    roots: RootCertStore,
    http: RustmailOAuthHttp,
}

impl std::fmt::Debug for GoogleOAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleOAuth")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("token_url", &self.token_url)
            .field("userinfo_url", &self.userinfo_url)
            .finish_non_exhaustive()
    }
}

impl GoogleOAuth {
    /// Продакшн-бэкенд из compile-time конфигурации (`RUSTMAIL_GOOGLE_CLIENT_ID`
    /// и `RUSTMAIL_GOOGLE_CLIENT_SECRET`); без неё — `oauth_not_configured`.
    pub fn new(roots: RootCertStore) -> CoreResult<Self> {
        Self::from_config(compiled_google_client_config()?, roots)
    }

    pub fn from_config(config: GoogleClientConfig, roots: RootCertStore) -> CoreResult<Self> {
        validate_client_id(config.client_id())?;
        validate_client_secret(config.client_secret())?;
        Ok(Self {
            client_id: config.client_id().to_string(),
            client_secret: config.client_secret().to_string(),
            token_url: GOOGLE_TOKEN_URL.to_string(),
            userinfo_url: GOOGLE_USERINFO_URL.to_string(),
            roots: roots.clone(),
            http: RustmailOAuthHttp::new(roots),
        })
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

impl OAuthBackend for GoogleOAuth {
    fn client_id(&self) -> &str {
        &self.client_id
    }

    fn exchange_code<'a>(
        &'a self,
        code: &'a str,
        verifier: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<TokenSet, TokenFailure>> {
        Box::pin(async move {
            let client = build_token_client(
                &self.client_id,
                &self.client_secret,
                redirect_uri,
                &self.token_url,
            )
            .map_err(|_| TokenFailure::kind(TokenError::Protocol))?;
            let result = client
                .exchange_code(oauth2::AuthorizationCode::new(code.to_string()))
                .set_pkce_verifier(PkceCodeVerifier::new(verifier.to_string()))
                .request_async(&self.http)
                .await
                .map_err(map_exchange_error)?;
            tracing::debug!(
                stage = "authorization_code_exchange",
                gmail_readonly_scope = gmail_readonly_scope_state(result.scopes()),
                "получен ответ Google token endpoint"
            );
            Ok(to_token_set(result))
        })
    }

    fn refresh<'a>(
        &'a self,
        refresh_token: &'a str,
    ) -> BoxFuture<'a, Result<TokenSet, TokenError>> {
        Box::pin(async move {
            let started = std::time::Instant::now();
            // redirect URI для refresh не обязателен; используем фиктивный
            // loopback-адрес, который проходит валидацию RedirectUrl.
            let client = build_token_client(
                &self.client_id,
                &self.client_secret,
                "http://127.0.0.1/callback",
                &self.token_url,
            )
            .map_err(|_| {
                tracing::warn!(
                    stage = "token_client_build",
                    error_code = "oauth_client_build_failed",
                    http_request_sent = false,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "не удалось подготовить refresh-запрос"
                );
                TokenError::Protocol
            })?;
            let result = client
                .exchange_refresh_token(&RefreshToken::new(refresh_token.to_string()))
                .request_async(&self.http)
                .await
                .map_err(|err| {
                    let failure = map_exchange_error(err);
                    let diagnostic = failure.diagnostics.as_ref();
                    tracing::warn!(stage = "token_endpoint", error_code = diagnostic.map(|info| info.category).unwrap_or("oauth_refresh_failed"), http_status = ?diagnostic.and_then(|info| info.http_status), duration_ms = started.elapsed().as_millis() as u64, "Google token endpoint не выдал access token");
                    failure.kind
                })?;
            tracing::debug!(
                stage = "token_endpoint",
                gmail_readonly_scope = gmail_readonly_scope_state(result.scopes()),
                duration_ms = started.elapsed().as_millis() as u64,
                "Google token endpoint выдал access token"
            );
            Ok(to_token_set(result))
        })
    }

    fn user_identity<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, Result<UserIdentity, TokenFailure>> {
        Box::pin(async move {
            let roots = self.roots.clone();
            let token = access_token.to_string();
            let url = self.userinfo_url.clone();
            let reply = tokio::task::spawn_blocking(move || {
                https::get_json_with_bearer(&url, &token, &roots, https::FORM_TIMEOUT)
            })
            .await
            .map_err(|_| TokenDiagnostics::category("network").failure(TokenError::Unavailable))?
            .map_err(map_userinfo_transport_failure)?;
            let status = reply.status;
            parse_userinfo_reply(&reply).map_err(|kind| {
                let category = match kind {
                    TokenError::Unavailable if is_retryable_status(status) => "http_status",
                    TokenError::Unavailable => "network",
                    _ => "userinfo_rejected",
                };
                TokenDiagnostics {
                    http_status: Some(status),
                    ..TokenDiagnostics::category(category)
                }
                .failure(kind)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::http_client::parse_oauth_error_body;
    use super::*;

    #[test]
    fn gmail_scope_state_distinguishes_absent_from_unreported() {
        assert_eq!(gmail_readonly_scope_state(None), "not_returned");
        assert_eq!(
            gmail_readonly_scope_state(Some(&vec![Scope::new("openid".into())])),
            "absent"
        );
        assert_eq!(
            gmail_readonly_scope_state(Some(&vec![Scope::new(GOOGLE_GMAIL_READONLY_SCOPE.into())])),
            "present"
        );
    }

    #[test]
    fn from_config_stores_both_values_and_redacts_secret_in_debug() {
        let config = GoogleClientConfig::new(
            "123-abc.apps.googleusercontent.com".into(),
            "synthetic-test-client-secret".into(),
        );
        let backend =
            GoogleOAuth::from_config(config, https::default_root_store()).expect("valid config");
        assert_eq!(backend.client_id(), "123-abc.apps.googleusercontent.com");
        let debug = format!("{backend:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("synthetic-test-client-secret"));
    }

    #[test]
    fn from_config_rejects_invalid_values() {
        let roots = || https::default_root_store();
        let bad_id = GoogleOAuth::from_config(
            GoogleClientConfig::new("bad id".into(), "synthetic-test-client-secret".into()),
            roots(),
        );
        assert!(matches!(bad_id, Err(CoreError::Invalid(_))));
        let bad_secret = GoogleOAuth::from_config(
            GoogleClientConfig::new(
                "123-abc.apps.googleusercontent.com".into(),
                "bad secret".into(),
            ),
            roots(),
        );
        assert!(matches!(bad_secret, Err(CoreError::Invalid(_))));
    }

    #[tokio::test]
    async fn compiled_configuration_drives_token_body_for_exchange_and_refresh() {
        // Тот же путь, что и в GoogleOAuth::exchange_code / refresh: значения
        // из GoogleClientConfig попадают в тело формы при AuthType::RequestBody.
        let config = GoogleClientConfig::new(
            "123-abc.apps.googleusercontent.com".into(),
            "synthetic-test-client-secret".into(),
        );
        let oauth = GoogleOAuth::from_config(config.clone(), https::default_root_store()).unwrap();
        let http = CaptureHttp::json(
            200,
            r#"{"access_token":"ya29.test","token_type":"Bearer","expires_in":3600,"refresh_token":"1//test"}"#,
        );
        let client = build_token_client(
            &oauth.client_id,
            &oauth.client_secret,
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("client");
        client
            .exchange_code(oauth2::AuthorizationCode::new("4/test-code".to_string()))
            .set_pkce_verifier(PkceCodeVerifier::new("test-pkce-verifier".to_string()))
            .request_async(&http)
            .await
            .expect("exchange");
        let exchange = parse_form(http.take().body());
        assert_eq!(exchange["client_id"], config.client_id());
        assert_eq!(exchange["client_secret"], config.client_secret());

        let http = CaptureHttp::json(
            200,
            r#"{"access_token":"ya29.next","token_type":"Bearer","expires_in":3600}"#,
        );
        client
            .exchange_refresh_token(&RefreshToken::new("1//refresh".to_string()))
            .request_async(&http)
            .await
            .expect("refresh");
        let refresh = parse_form(http.take().body());
        assert_eq!(refresh["client_id"], config.client_id());
        assert_eq!(refresh["client_secret"], config.client_secret());
    }

    fn parse(url: &str) -> std::collections::HashMap<String, String> {
        let parsed = url::Url::parse(url).expect("valid url");
        assert_eq!(parsed.host_str(), Some("accounts.google.com"));
        assert_eq!(parsed.path(), "/o/oauth2/v2/auth");
        parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn authorization_url_has_pkce_s256_state_and_approved_scopes() {
        let start = begin_authorization(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("start");
        let params = parse(&start.authorization_url);
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["client_id"], "123-abc.apps.googleusercontent.com");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:53682/callback");
        assert_eq!(params["code_challenge_method"], "S256");
        let challenge = &params["code_challenge"];
        assert!(!challenge.is_empty());
        assert!(!challenge.contains('='));
        assert_eq!(params["state"], start.csrf_state);
        assert!(!start.csrf_state.is_empty());
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["prompt"], "select_account consent");
        assert!(params.contains_key("scope"));
        assert!(!params.contains_key("client_secret"));
        // state и verifier — разные случайные значения
        assert_ne!(start.csrf_state, start.pkce_verifier);
        let scopes = params["scope"].split(' ').collect::<Vec<_>>();
        assert_eq!(scopes, GOOGLE_SCOPES.to_vec());
        // PKCE S256: verifier соответствует challenge (сверка через библиотеку)
        let recomputed = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(
            start.pkce_verifier.clone(),
        ));
        assert_eq!(recomputed.as_str(), challenge);
    }

    #[test]
    fn readonly_gmail_scope_requests_full_set_and_include_granted_scopes_parameter() {
        let base = begin_authorization(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("base start");
        let base_params = parse(&base.authorization_url);
        assert!(!base_params.contains_key("include_granted_scopes"));
        let consent = begin_authorization_with_gmail(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
            true,
        )
        .expect("consent start");
        let params = parse(&consent.authorization_url);
        let scopes = params["scope"].split(' ').collect::<Vec<_>>();
        let mut expected = GOOGLE_SCOPES.to_vec();
        expected.push(GOOGLE_GMAIL_READONLY_SCOPE);
        assert_eq!(scopes, expected);
        assert_eq!(params["include_granted_scopes"], "true");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["prompt"], "select_account consent");
        assert_eq!(params["state"], consent.csrf_state);
        assert!(!params.contains_key("client_secret"));
    }

    #[test]
    fn desktop_write_consent_requests_full_scopes_without_incremental_parameter() {
        let start = begin_authorization_for_gmail_access(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
            Some(crate::services::oauth::provider::GOOGLE_GMAIL_MODIFY_SCOPE),
            false,
        )
        .unwrap();
        let params = parse(&start.authorization_url);
        let scopes = params["scope"].split(' ').collect::<Vec<_>>();
        let mut expected = GOOGLE_SCOPES.to_vec();
        expected.push(crate::services::oauth::provider::GOOGLE_GMAIL_MODIFY_SCOPE);
        assert_eq!(scopes, expected);
        assert!(!params.contains_key("include_granted_scopes"));
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["access_type"], "offline");
    }

    #[test]
    fn each_authorization_start_has_fresh_state_and_verifier() {
        let a = begin_authorization(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:1/callback",
            GOOGLE_TOKEN_URL,
        )
        .unwrap();
        let b = begin_authorization(
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:1/callback",
            GOOGLE_TOKEN_URL,
        )
        .unwrap();
        assert_ne!(a.csrf_state, b.csrf_state);
        assert_ne!(a.pkce_verifier, b.pkce_verifier);
    }

    fn json_reply(status: u16, content_type: &str, body: &str) -> https::FormPostResponse {
        https::FormPostResponse {
            status,
            content_type: Some(content_type.to_string()),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn userinfo_identity_uses_sub_and_keeps_email_as_display() {
        let reply = json_reply(
            200,
            "application/json; charset=UTF-8",
            r#"{"sub":"109876543210","email":"changed@example.com","email_verified":true}"#,
        );
        let identity = parse_userinfo_reply(&reply).expect("identity");
        assert_eq!(identity.subject, "109876543210");
        assert_eq!(identity.email, "changed@example.com");
        assert_ne!(identity.subject, identity.email);
    }

    #[test]
    fn userinfo_requires_verified_email_and_valid_sub() {
        let cases = [
            r#"{"sub":"123","email":"a@example.com"}"#,
            r#"{"sub":"123","email":"a@example.com","email_verified":false}"#,
            r#"{"sub":"123","email":"a@example.com","email_verified":"true"}"#,
            r#"{"email":"a@example.com","email_verified":true}"#,
            r#"{"sub":"","email":"a@example.com","email_verified":true}"#,
            r#"{"sub":"has space","email":"a@example.com","email_verified":true}"#,
            r#"{"sub":"123","email_verified":true}"#,
            r#"{"sub":"123","email":"not-an-email","email_verified":true}"#,
            r#"not json"#,
        ];
        for body in cases {
            assert_eq!(
                parse_userinfo_reply(&json_reply(200, "application/json", body)),
                Err(TokenError::Protocol),
                "body: {body}"
            );
        }
    }

    #[test]
    fn userinfo_status_and_content_type_are_classified() {
        let ok = r#"{"sub":"123","email":"a@example.com","email_verified":true}"#;
        for status in [401, 403, 400] {
            assert_eq!(
                parse_userinfo_reply(&json_reply(status, "application/json", ok)),
                Err(TokenError::Protocol),
                "status: {status}"
            );
        }
        for status in [429, 500, 503] {
            assert_eq!(
                parse_userinfo_reply(&json_reply(status, "application/json", ok)),
                Err(TokenError::Unavailable),
                "status: {status}"
            );
        }
        for status in [100, 302] {
            assert_eq!(
                parse_userinfo_reply(&json_reply(status, "application/json", ok)),
                Err(TokenError::Protocol),
                "status: {status}"
            );
        }
        assert!(parse_userinfo_reply(&json_reply(201, "application/json", ok)).is_ok());
        assert_eq!(
            parse_userinfo_reply(&json_reply(200, "text/html", ok)),
            Err(TokenError::Protocol)
        );
        // Отсутствие Content-Type допускается контрактом адаптера (тело всё
        // равно строго разбирается как JSON).
        let no_type = https::FormPostResponse {
            status: 200,
            content_type: None,
            body: ok.as_bytes().to_vec(),
        };
        assert!(parse_userinfo_reply(&no_type).is_ok());
    }

    #[test]
    fn token_endpoint_errors_map_to_safe_categories() {
        use oauth2::basic::BasicErrorResponseType as ErrType;
        fn server(
            error: ErrType,
        ) -> RequestTokenError<OAuthHttpError, StandardErrorResponse<ErrType>> {
            RequestTokenError::ServerResponse(StandardErrorResponse::new(error, None, None))
        }
        assert_eq!(
            map_token_error(server(ErrType::InvalidGrant)),
            TokenError::InvalidGrant
        );
        assert_eq!(
            map_token_error(server(ErrType::Extension("access_denied".into()))),
            TokenError::Denied
        );
        for error in [
            ErrType::InvalidClient,
            ErrType::InvalidScope,
            ErrType::Extension("invalid_client".into()),
        ] {
            assert_eq!(map_token_error(server(error)), TokenError::Protocol);
        }
        for status in [408, 429, 500, 503] {
            assert_eq!(
                map_token_error(RequestTokenError::Request(OAuthHttpError::RetryableStatus(
                    status
                ))),
                TokenError::Unavailable,
                "status: {status}"
            );
        }
        for transport in [
            FormPostError::Timeout,
            FormPostError::Resolve,
            FormPostError::Connect,
            FormPostError::Tls,
            FormPostError::Io,
        ] {
            assert_eq!(
                map_token_error(RequestTokenError::Request(OAuthHttpError::Transport(
                    transport
                ))),
                TokenError::Unavailable
            );
        }
        assert_eq!(
            map_token_error(RequestTokenError::Request(
                OAuthHttpError::UnexpectedContentType
            )),
            TokenError::Protocol
        );
        assert_eq!(
            map_token_error(RequestTokenError::Other("x".into())),
            TokenError::Protocol
        );
    }

    #[test]
    fn exchange_diagnostics_keep_google_error_code_status_and_description() {
        use oauth2::basic::BasicErrorResponseType as ErrType;
        let rejected = RequestTokenError::Request(OAuthHttpError::Rejected {
            status: 400,
            error: Some("invalid_grant".to_string()),
            description: Some("Malformed auth code.".to_string()),
        });
        let failure = map_exchange_error(rejected);
        assert_eq!(failure.kind, TokenError::InvalidGrant);
        let diag = failure.diagnostics.expect("diagnostics");
        assert_eq!(diag.category, "invalid_grant");
        assert_eq!(diag.http_status, Some(400));
        assert_eq!(diag.oauth_error.as_deref(), Some("invalid_grant"));
        assert_eq!(diag.description.as_deref(), Some("Malformed auth code."));

        for (code, category, kind) in [
            ("invalid_client", "invalid_client", TokenError::Protocol),
            ("invalid_request", "invalid_request", TokenError::Protocol),
            (
                "unauthorized_client",
                "unauthorized_client",
                TokenError::Protocol,
            ),
            (
                "unsupported_grant_type",
                "unsupported_grant_type",
                TokenError::Protocol,
            ),
            ("invalid_scope", "invalid_scope", TokenError::Protocol),
        ] {
            let failure =
                map_exchange_error(RequestTokenError::Request(OAuthHttpError::Rejected {
                    status: 400,
                    error: Some(code.to_string()),
                    description: None,
                }));
            assert_eq!(failure.kind, kind, "{code}");
            let diag = failure.diagnostics.expect("diagnostics");
            assert_eq!(diag.category, category, "{code}");
            assert_eq!(diag.oauth_error.as_deref(), Some(code));
            assert_eq!(diag.http_status, Some(400));
        }

        // ServerResponse (JSON-ошибка уровня oauth2): статус неизвестен, код и
        // описание — из разобранного ответа.
        let failure = map_exchange_error(RequestTokenError::ServerResponse(
            StandardErrorResponse::new(ErrType::InvalidGrant, Some("bad code".to_string()), None),
        ));
        assert_eq!(failure.kind, TokenError::InvalidGrant);
        let diag = failure.diagnostics.expect("diagnostics");
        assert_eq!(diag.category, "invalid_grant");
        assert_eq!(diag.http_status, None);
        assert_eq!(diag.oauth_error.as_deref(), Some("invalid_grant"));
        assert_eq!(diag.description.as_deref(), Some("bad code"));
    }

    #[test]
    fn exchange_diagnostics_classify_transport_and_invalid_responses() {
        for status in [429, 500, 503] {
            let failure = map_exchange_error(RequestTokenError::Request(
                OAuthHttpError::RetryableStatus(status),
            ));
            assert_eq!(failure.kind, TokenError::Unavailable);
            let diag = failure.diagnostics.expect("diagnostics");
            assert_eq!(diag.category, "http_status");
            assert_eq!(diag.http_status, Some(status));
        }
        let failure = map_exchange_error(RequestTokenError::Request(
            OAuthHttpError::InvalidErrorResponse(502),
        ));
        assert_eq!(failure.kind, TokenError::Protocol);
        let diag = failure.diagnostics.expect("diagnostics");
        assert_eq!(diag.category, "invalid_response");
        assert_eq!(diag.http_status, Some(502));

        let failure = map_exchange_error(RequestTokenError::Other(
            "failed to parse server response".to_string(),
        ));
        assert_eq!(failure.kind, TokenError::Protocol);
        assert_eq!(
            failure.diagnostics.expect("diagnostics").category,
            "protocol"
        );

        let failure = map_exchange_error(RequestTokenError::Request(OAuthHttpError::Transport(
            FormPostError::Timeout,
        )));
        assert_eq!(failure.kind, TokenError::Unavailable);
        assert_eq!(
            failure.diagnostics.expect("diagnostics").category,
            "timeout"
        );

        let failure = map_exchange_error(RequestTokenError::Request(OAuthHttpError::Transport(
            FormPostError::Resolve,
        )));
        assert_eq!(failure.kind, TokenError::Unavailable);
        assert_eq!(
            failure.diagnostics.expect("diagnostics").category,
            "network"
        );

        let failure = map_exchange_error(RequestTokenError::Request(
            OAuthHttpError::UnexpectedContentType,
        ));
        assert_eq!(failure.kind, TokenError::Protocol);
        assert_eq!(
            failure.diagnostics.expect("diagnostics").category,
            "invalid_response"
        );
    }

    #[test]
    fn exchange_diagnostics_drop_extraneous_fields_from_error_body() {
        // В теле ошибки Google могут оказаться лишние поля: в диагностику
        // попадают только error и error_description.
        let body = br#"{"error":"invalid_grant","error_description":"Bad Request","access_token":"ya29.secret","refresh_token":"1//secret","code":"4/secret"}"#;
        let (error, description) = parse_oauth_error_body(body).expect("parsed");
        let failure = map_exchange_error(RequestTokenError::Request(OAuthHttpError::Rejected {
            status: 400,
            error,
            description,
        }));
        let diag = failure.diagnostics.expect("diagnostics");
        assert_eq!(diag.oauth_error.as_deref(), Some("invalid_grant"));
        assert_eq!(diag.description.as_deref(), Some("Bad Request"));
        let rendered = format!("{:?}", diag);
        assert!(!rendered.contains("ya29.secret"));
        assert!(!rendered.contains("1//secret"));
        assert!(!rendered.contains("4/secret"));
    }

    struct CaptureHttp {
        reply: oauth2::HttpResponse,
        captured: std::sync::Mutex<Option<oauth2::HttpRequest>>,
    }

    impl CaptureHttp {
        fn json(status: u16, body: &str) -> Self {
            let reply = oauth2::http::Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(body.as_bytes().to_vec())
                .expect("response");
            Self {
                reply,
                captured: std::sync::Mutex::new(None),
            }
        }

        fn take(&self) -> oauth2::HttpRequest {
            self.captured
                .lock()
                .expect("lock")
                .take()
                .expect("captured request")
        }
    }

    impl<'c> oauth2::AsyncHttpClient<'c> for CaptureHttp {
        type Error = OAuthHttpError;
        type Future = std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<oauth2::HttpResponse, Self::Error>>
                    + Send
                    + 'c,
            >,
        >;

        fn call(&'c self, request: oauth2::HttpRequest) -> Self::Future {
            Box::pin(async move {
                *self.captured.lock().expect("lock") = Some(request);
                Ok(self.reply.clone())
            })
        }
    }

    fn parse_form(body: &[u8]) -> std::collections::HashMap<String, String> {
        let body = std::str::from_utf8(body).expect("utf8 body");
        let parsed = url::Url::parse(&format!("https://example.invalid/?{body}")).expect("form");
        parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[tokio::test]
    async fn exchange_token_request_sends_client_secret_in_form_body() {
        let http = CaptureHttp::json(
            200,
            r#"{"access_token":"ya29.test","token_type":"Bearer","expires_in":3600,"refresh_token":"1//test","scope":"openid email profile"}"#,
        );
        let client = build_token_client(
            "123-abc.apps.googleusercontent.com",
            "synthetic-test-client-secret",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("client");
        let tokens = client
            .exchange_code(oauth2::AuthorizationCode::new("4/test-code".to_string()))
            .set_pkce_verifier(PkceCodeVerifier::new("test-pkce-verifier".to_string()))
            .request_async(&http)
            .await
            .expect("token response");
        assert_eq!(tokens.access_token().secret(), "ya29.test");
        assert_eq!(
            tokens.refresh_token().map(|token| token.secret().as_str()),
            Some("1//test")
        );

        let request = http.take();
        assert_eq!(request.method(), oauth2::http::Method::POST);
        assert_eq!(request.uri().to_string(), GOOGLE_TOKEN_URL);
        assert!(request.headers().get("authorization").is_none());
        let params = parse_form(request.body());
        assert_eq!(params["grant_type"], "authorization_code");
        assert_eq!(params["code"], "4/test-code");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:53682/callback");
        assert_eq!(params["code_verifier"], "test-pkce-verifier");
        assert_eq!(params["client_id"], "123-abc.apps.googleusercontent.com");
        assert_eq!(params["client_secret"], "synthetic-test-client-secret");
    }

    #[tokio::test]
    async fn refresh_token_request_sends_client_secret_in_form_body() {
        let http = CaptureHttp::json(
            200,
            r#"{"access_token":"ya29.next","token_type":"Bearer","expires_in":3600}"#,
        );
        let client = build_token_client(
            "123-abc.apps.googleusercontent.com",
            "synthetic-test-client-secret",
            "http://127.0.0.1/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("client");
        client
            .exchange_refresh_token(&RefreshToken::new("1//refresh".to_string()))
            .request_async(&http)
            .await
            .expect("refresh response");
        let request = http.take();
        assert!(request.headers().get("authorization").is_none());
        let params = parse_form(request.body());
        assert_eq!(params["grant_type"], "refresh_token");
        assert_eq!(params["refresh_token"], "1//refresh");
        assert_eq!(params["client_id"], "123-abc.apps.googleusercontent.com");
        assert_eq!(params["client_secret"], "synthetic-test-client-secret");
    }

    #[tokio::test]
    async fn token_failure_diagnostics_do_not_leak_client_secret_code_or_verifier() {
        let http = CaptureHttp::json(
            400,
            r#"{"error":"invalid_request","error_description":"client_secret is missing."}"#,
        );
        let client = build_token_client(
            "123-abc.apps.googleusercontent.com",
            "synthetic-test-client-secret",
            "http://127.0.0.1:53682/callback",
            GOOGLE_TOKEN_URL,
        )
        .expect("client");
        let err = client
            .exchange_code(oauth2::AuthorizationCode::new("4/test-code".to_string()))
            .set_pkce_verifier(PkceCodeVerifier::new("test-pkce-verifier".to_string()))
            .request_async(&http)
            .await
            .expect_err("rejected");
        let failure = map_exchange_error(err);
        let rendered = format!("{:?}", failure);
        assert!(!rendered.contains("synthetic-test-client-secret"));
        assert!(!rendered.contains("4/test-code"));
        assert!(!rendered.contains("test-pkce-verifier"));
    }

    #[test]
    fn client_secret_validation_rejects_empty_or_whitespace() {
        assert!(validate_client_secret("synthetic-client-secret_123").is_ok());
        assert!(validate_client_secret("").is_err());
        assert!(validate_client_secret("has space").is_err());
        assert!(validate_client_secret("bad\r\nsecret").is_err());
        assert!(validate_client_secret(&"a".repeat(257)).is_err());
    }
}
