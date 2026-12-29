//! `AsyncHttpClient` из `oauth2` 5.0.0 поверх существующего HTTPS-адаптера
//! RustMail (`adapters::https::post_form_with_timeout`): тот же TLS-стек
//! rustls + webpki-roots, та же проверка публичных IP, без редиректов,
//! с таймаутом и лимитом размера ответа.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oauth2::http::{Method, Response, StatusCode};
use oauth2::{AsyncHttpClient, HttpResponse};

use crate::adapters::https::{self, FormPostError, RootCertStore};

pub const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Ошибка HTTP-обмена с OAuth-сервером. Не содержит тела ответа, URL и токенов.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthHttpError {
    #[error("HTTP-транспорт OAuth: {0}")]
    Transport(FormPostError),
    /// Сервер ответил 429/5xx (или 408) — временная недоступность.
    #[error("OAuth-сервер временно недоступен (HTTP {0})")]
    RetryableStatus(u16),
    /// Ответ пришёл не как JSON (неожиданный Content-Type).
    #[error("неожиданный Content-Type ответа OAuth-сервера")]
    UnexpectedContentType,
    /// Token endpoint отклонил запрос: только безопасные поля ошибки.
    #[error("OAuth-сервер отклонил запрос (HTTP {status})")]
    Rejected {
        status: u16,
        error: Option<String>,
        description: Option<String>,
    },
    /// Ответ с HTTP-ошибкой не разобран как OAuth JSON-ошибка.
    #[error("некорректный ответ OAuth-сервера (HTTP {0})")]
    InvalidErrorResponse(u16),
}

impl OAuthHttpError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Transport(err) => err.code(),
            Self::RetryableStatus(_) => "oauth_server_unavailable",
            Self::UnexpectedContentType => "oauth_invalid_response",
            Self::Rejected { .. } => "oauth_error_response",
            Self::InvalidErrorResponse(_) => "oauth_invalid_response",
        }
    }
}

/// Код OAuth-ошибки: короткий ASCII-токен, иначе отбрасывается.
pub fn sanitize_oauth_code(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Человекочитаемое описание ошибки без управляющих символов и с лимитом длины.
pub fn sanitize_oauth_description(value: &str) -> Option<String> {
    let cleaned: String = value.chars().filter(|c| !c.is_control()).collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(collapsed.chars().take(200).collect())
}

pub(crate) fn parse_oauth_error_body(body: &[u8]) -> Option<(Option<String>, Option<String>)> {
    let parsed: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = parsed
        .get("error")
        .and_then(|value| value.as_str())
        .and_then(sanitize_oauth_code);
    let description = parsed
        .get("error_description")
        .and_then(|value| value.as_str())
        .and_then(sanitize_oauth_description);
    if error.is_none() && description.is_none() {
        return None;
    }
    Some((error, description))
}

/// Проверяет, что Content-Type ответа — JSON (`application/json` или `*+json`).
/// Отсутствие заголовка допускается; явно не-JSON тип отклоняется.
pub fn is_json_content_type(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return true;
    };
    let essence = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    essence == "application/json" || essence.ends_with("+json")
}

/// HTTP-статус, который классифицируется как временная недоступность.
pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..=599).contains(&status)
}

/// Транспорт OAuth-запросов. Хранит только корневые сертификаты и таймаут.
#[derive(Clone)]
pub struct RustmailOAuthHttp {
    roots: Arc<RootCertStore>,
    timeout: Duration,
}

impl RustmailOAuthHttp {
    pub fn new(roots: RootCertStore) -> Self {
        Self {
            roots: Arc::new(roots),
            timeout: OAUTH_HTTP_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl<'c> AsyncHttpClient<'c> for RustmailOAuthHttp {
    type Error = OAuthHttpError;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Self::Error>> + Send + 'c>>;

    fn call(&'c self, request: oauth2::HttpRequest) -> Self::Future {
        let roots = self.roots.clone();
        let timeout = self.timeout;
        Box::pin(async move {
            // Token endpoint принимает только POST формы; иные методы не отправляются.
            if request.method() != Method::POST {
                return Err(OAuthHttpError::Transport(FormPostError::InvalidTarget));
            }
            let url = request.uri().to_string();
            let body = String::from_utf8(request.into_body())
                .map_err(|_| OAuthHttpError::Transport(FormPostError::InvalidTarget))?;
            let reply = tokio::task::spawn_blocking(move || {
                https::post_form_with_timeout(&url, &body, &roots, timeout)
            })
            .await
            .map_err(|_| OAuthHttpError::Transport(FormPostError::Io))?
            .map_err(OAuthHttpError::Transport)?;
            if is_retryable_status(reply.status) {
                return Err(OAuthHttpError::RetryableStatus(reply.status));
            }
            if !(200..300).contains(&reply.status) && reply.status >= 400 {
                if !is_json_content_type(reply.content_type.as_deref()) {
                    return Err(OAuthHttpError::InvalidErrorResponse(reply.status));
                }
                let Some((error, description)) = parse_oauth_error_body(&reply.body) else {
                    return Err(OAuthHttpError::InvalidErrorResponse(reply.status));
                };
                return Err(OAuthHttpError::Rejected {
                    status: reply.status,
                    error,
                    description,
                });
            }
            if !is_json_content_type(reply.content_type.as_deref()) {
                return Err(OAuthHttpError::UnexpectedContentType);
            }
            let status = StatusCode::from_u16(reply.status)
                .map_err(|_| OAuthHttpError::Transport(FormPostError::Protocol))?;
            Response::builder()
                .status(status)
                .header(
                    "content-type",
                    reply
                        .content_type
                        .clone()
                        .unwrap_or_else(|| "application/json".to_string()),
                )
                .body(reply.body)
                .map_err(|_| OAuthHttpError::Transport(FormPostError::Protocol))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_statuses_are_only_timeouts_rate_limits_and_5xx() {
        for status in [408, 429, 500, 502, 503, 599] {
            assert!(is_retryable_status(status), "status {status}");
        }
        for status in [200, 301, 400, 401, 403, 404, 600] {
            assert!(!is_retryable_status(status), "status {status}");
        }
    }

    #[test]
    fn json_content_type_must_be_json_essence() {
        for value in [
            "application/json",
            "application/json; charset=UTF-8",
            "APPLICATION/JSON; charset=utf-8",
            "application/problem+json",
        ] {
            assert!(is_json_content_type(Some(value)), "{value}");
        }
        for value in [
            "text/html",
            "text/plain",
            "application/x-www-form-urlencoded",
        ] {
            assert!(!is_json_content_type(Some(value)), "{value}");
        }
        assert!(is_json_content_type(None));
    }

    #[test]
    fn oauth_error_body_keeps_only_safe_error_and_description() {
        let body = br#"{"error":"invalid_grant","error_description":"Bad Request\n  token has been revoked","extra":"ignored"}"#;
        assert_eq!(
            parse_oauth_error_body(body),
            Some((
                Some("invalid_grant".to_string()),
                Some("Bad Request token has been revoked".to_string())
            ))
        );
        // Не-JSON и JSON без полей ошибки не разбираются.
        assert_eq!(parse_oauth_error_body(b"<html>Bad Request</html>"), None);
        assert_eq!(parse_oauth_error_body(br#"{"foo":"bar"}"#), None);
        assert_eq!(parse_oauth_error_body(br#"{"error":""}"#), None);
        // Небезопасный код отбрасывается, описание остаётся.
        assert_eq!(
            parse_oauth_error_body(
                br#"{"error":"invalid grant!<script>","error_description":"denied"}"#
            ),
            Some((None, Some("denied".to_string())))
        );
    }

    #[test]
    fn diagnostics_sanitizers_bound_and_clean_values() {
        assert_eq!(
            sanitize_oauth_code("invalid_client"),
            Some("invalid_client".to_string())
        );
        assert_eq!(sanitize_oauth_code(""), None);
        assert_eq!(sanitize_oauth_code(&"a".repeat(65)), None);
        assert_eq!(sanitize_oauth_code("access denied"), None);

        let long = format!("{}\u{0000} tail", "x".repeat(300));
        let cleaned = sanitize_oauth_description(&long).expect("description");
        assert_eq!(cleaned.chars().count(), 200);
        assert!(!cleaned.chars().any(char::is_control));
        assert_eq!(sanitize_oauth_description("  \n\t "), None);
    }

    #[test]
    fn rejected_error_message_does_not_echo_server_body() {
        let err = OAuthHttpError::Rejected {
            status: 400,
            error: Some("invalid_grant".to_string()),
            description: Some("Malformed auth code".to_string()),
        };
        let message = err.to_string();
        assert!(message.contains("HTTP 400"));
        assert!(!message.contains("Malformed"));
        assert!(!message.contains("invalid_grant"));
        assert_eq!(err.code(), "oauth_error_response");
        assert_eq!(
            OAuthHttpError::InvalidErrorResponse(502).code(),
            "oauth_invalid_response"
        );
    }
}
