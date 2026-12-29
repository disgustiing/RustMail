//! IMAP-адаптер: TLS-подключение к серверу, проверка credentials и LIST.
//!
//! Реализует порт `ImapProbe`. Поддерживаются явный TLS (обычно 993) и
//! STARTTLS (обычно 143) с обязательной проверкой сертификата сервера.
//! Незашифрованные соединения и отключение проверки сертификатов не предусмотрены.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use webpki_roots::TLS_SERVER_ROOTS;

use crate::domain::account::ImapSecurity;
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{
    DeleteRequest, DraftCopyLocation, DraftCopyRequest, FetchFlagsRequest, FetchOutcome,
    FetchRequest, IdleCycleOutcome, IdleWatchRequest, ImapAppend, ImapCredentials, ImapEndpoint,
    ImapFetch, ImapIdle, ImapProbe, MoveRequest, RemoteFlags, RemoteMailbox, SelectedMailbox,
    StoreFlagsRequest, StoreSeenRequest, UidIndex,
};

mod proto;
mod utf7;

use proto::{IdleEvent, Session};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct ImapClient {
    roots: RootCertStore,
}

impl ImapClient {
    /// Корневые сертификаты из системного хранилища webpki (Mozilla).
    pub fn new() -> Self {
        let roots = RootCertStore::from_iter(TLS_SERVER_ROOTS.iter().cloned());
        Self { roots }
    }

    /// Своё хранилище корней — для тестов с локальным сервером.
    pub fn with_root_store(roots: RootCertStore) -> Self {
        Self { roots }
    }
}

impl Default for ImapClient {
    fn default() -> Self {
        Self::new()
    }
}

fn tcp_connect(host: &str, port: u16) -> CoreResult<TcpStream> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|_| CoreError::Connection(format!("не удалось найти сервер {host}")))?;
    let mut last: Option<std::io::Error> = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
    }
    Err(CoreError::Connection(format!(
        "не удалось подключиться к {host}:{port} ({})",
        last.map(|err| err.kind().to_string())
            .unwrap_or_else(|| "нет адресов".into())
    )))
}

fn tls_stream(
    mut tcp: TcpStream,
    host: &str,
    roots: &RootCertStore,
) -> CoreResult<StreamOwned<ClientConnection, TcpStream>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| CoreError::Tls("TLS недоступен в этой сборке".into()))?
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| CoreError::Connection(format!("некорректное имя сервера {host}")))?;
    let mut conn = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|_| CoreError::Tls("не удалось начать TLS-сессию".into()))?;
    // Явный handshake, чтобы ошибки сертификата не смешались с ошибками протокола.
    conn.complete_io(&mut tcp)
        .map_err(|_| CoreError::Tls("сервер не прошёл проверку TLS-сертификата".into()))?;
    Ok(StreamOwned::new(conn, tcp))
}

fn configure_io(tcp: &TcpStream) {
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
}

fn probe_blocking(
    endpoint: &ImapEndpoint,
    credentials: &ImapCredentials,
    roots: &RootCertStore,
) -> CoreResult<Vec<RemoteMailbox>> {
    let host = endpoint.host.trim();
    let tcp = tcp_connect(host, endpoint.port)?;
    configure_io(&tcp);

    match endpoint.security {
        ImapSecurity::Tls => {
            let tls = tls_stream(tcp, host, roots)?;
            let mut session = Session::new(tls);
            session.read_greeting()?;
            session.login(&credentials.username, &credentials.password)?;
            let mailboxes = session.list_mailboxes()?;
            session.logout();
            Ok(mailboxes)
        }
        ImapSecurity::StartTls => {
            let mut session = Session::new(tcp);
            session.read_greeting()?;
            let caps = session.capabilities()?;
            if !caps.contains("STARTTLS") {
                return Err(CoreError::Tls(
                    "сервер не предлагает STARTTLS; небезопасное соединение не используется".into(),
                ));
            }
            session.starttls()?;
            let tcp = session.into_inner();
            let tls = tls_stream(tcp, host, roots)?;
            let mut session = Session::new(tls);
            session.capabilities()?;
            session.login(&credentials.username, &credentials.password)?;
            let mailboxes = session.list_mailboxes()?;
            session.logout();
            Ok(mailboxes)
        }
    }
}

#[async_trait]
impl ImapAppend for ImapClient {
    async fn append(
        &self,
        endpoint: &ImapEndpoint,
        credentials: &ImapCredentials,
        remote_key: &str,
        flags: &str,
        raw: &[u8],
    ) -> CoreResult<Option<u32>> {
        let endpoint = endpoint.clone();
        let credentials = credentials.clone();
        let remote_key = remote_key.to_string();
        let flags = flags.to_string();
        let raw = raw.to_vec();
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || {
            with_authenticated_session(&endpoint, &credentials, &roots, |session| {
                session.append_message(&remote_key, &flags, &raw)
            })
        })
        .await
        .map_err(|_| CoreError::Connection("внутренняя ошибка задачи APPEND".into()))?
    }
}

#[async_trait]
impl ImapProbe for ImapClient {
    async fn probe(
        &self,
        endpoint: &ImapEndpoint,
        credentials: &ImapCredentials,
    ) -> CoreResult<Vec<RemoteMailbox>> {
        let endpoint = endpoint.clone();
        let credentials = credentials.clone();
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || probe_blocking(&endpoint, &credentials, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи подключения".into()))?
    }
}

type TlsStream = StreamOwned<ClientConnection, TcpStream>;

/// Открывает аутентифицированную сессию (TLS или STARTTLS), выполняет `f` и
/// закрывает соединение. Используется всеми IMAP-операциями кроме probe.
fn with_authenticated_session<T>(
    endpoint: &ImapEndpoint,
    credentials: &ImapCredentials,
    roots: &RootCertStore,
    f: impl FnOnce(&mut Session<TlsStream>) -> CoreResult<T>,
) -> CoreResult<T> {
    let host = endpoint.host.trim().to_string();
    let tcp = tcp_connect(&host, endpoint.port)?;
    configure_io(&tcp);
    let mut session = match endpoint.security {
        ImapSecurity::Tls => {
            let tls = tls_stream(tcp, &host, roots)?;
            let mut session = Session::new(tls);
            session.read_greeting()?;
            session
        }
        ImapSecurity::StartTls => {
            let mut plain = Session::new(tcp);
            plain.read_greeting()?;
            let caps = plain.capabilities()?;
            if !caps.contains("STARTTLS") {
                return Err(CoreError::Tls(
                    "сервер не предлагает STARTTLS; небезопасное соединение не используется".into(),
                ));
            }
            plain.starttls()?;
            let tcp = plain.into_inner();
            let tls = tls_stream(tcp, &host, roots)?;
            let mut session = Session::new(tls);
            session.capabilities()?;
            session
        }
    };
    session.login(&credentials.username, &credentials.password)?;
    let result = f(&mut session);
    session.logout();
    result
}

fn body_fetch_range(
    request: &FetchRequest,
    selected: &SelectedMailbox,
) -> CoreResult<Option<String>> {
    let reset = request
        .known_uid_validity
        .is_some_and(|known| known != selected.uid_validity);
    let range = if let Some((start, end)) = request.uid_range {
        if start == 0 || end < start {
            return Err(CoreError::Invalid("некорректный диапазон IMAP UID".into()));
        }
        Some(format!("{start}:{end}"))
    } else if reset {
        Some(format!("1:{}", request.reset_batch_size.max(1)))
    } else if let Some(last_uid) = request.last_uid {
        match last_uid.checked_add(1) {
            // UIDNEXT is the next predicted UID. An arrival after SELECT is
            // picked up on the next sync; a gap never warrants fetching an old body.
            Some(start) if selected.uid_next == 0 || start < selected.uid_next => {
                Some(format!("{start}:{}", u32::MAX))
            }
            _ => None,
        }
    } else {
        Some("1:*".to_string())
    };
    Ok((selected.exists > 0).then_some(range).flatten())
}

fn fetch_blocking(request: &FetchRequest, roots: &RootCertStore) -> CoreResult<FetchOutcome> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        let selected = session.select_mailbox(&request.mailbox_remote_key)?;
        fetch_selected(session, request, selected)
    })
}

fn fetch_selected<S: Read + Write>(
    session: &mut Session<S>,
    request: &FetchRequest,
    selected: SelectedMailbox,
) -> CoreResult<FetchOutcome> {
    let range = body_fetch_range(request, &selected)?;
    let mut messages = Vec::new();
    let mut failures = Vec::new();
    let skipped = if let Some(range) = range {
        tracing::info!(
            operation = "imap_body_fetch",
            body_fetch_issued = true,
            "IMAP-запрос тел писем отправляется"
        );
        session.uid_fetch(&range, &mut messages, &mut failures)?
    } else {
        tracing::info!(
            operation = "imap_body_fetch",
            body_fetch_issued = false,
            reason = if selected.exists == 0 {
                "empty_mailbox"
            } else {
                "no_new_uid"
            },
            "IMAP-запрос тел писем пропущен"
        );
        0
    };
    Ok(FetchOutcome {
        uid_validity: selected.uid_validity,
        uid_next: selected.uid_next,
        messages,
        skipped,
        failures,
    })
}

fn mark_seen_blocking(request: &StoreSeenRequest, roots: &RootCertStore) -> CoreResult<()> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        session.select_mailbox(&request.mailbox_remote_key)?;
        session.uid_store_seen(request.uid)
    })
}

fn mark_seen_many_blocking(request: &StoreFlagsRequest, roots: &RootCertStore) -> CoreResult<()> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        session.select_mailbox(&request.mailbox_remote_key)?;
        session.uid_store_seen_many(&request.uids)
    })
}

fn move_blocking(request: &MoveRequest, roots: &RootCertStore) -> CoreResult<()> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        session.select_mailbox(&request.mailbox_remote_key)?;
        session.move_messages(&request.uids, &request.destination_remote_key)
    })
}

fn delete_blocking(request: &DeleteRequest, roots: &RootCertStore) -> CoreResult<()> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        session.select_mailbox(&request.mailbox_remote_key)?;
        session.delete_messages(&request.uids)
    })
}

fn locate_draft_blocking(
    request: &DraftCopyRequest,
    roots: &RootCertStore,
) -> CoreResult<Option<DraftCopyLocation>> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        let result = match (&request.operation_id, &request.content_fingerprint) {
            (Some(operation_id), Some(fingerprint)) => session.locate_draft_copy_verified(
                &request.mailbox_remote_key,
                &request.message_id,
                (operation_id, fingerprint),
            ),
            (None, None) => {
                session.locate_draft_copy(&request.mailbox_remote_key, &request.message_id)
            }
            _ => Err(CoreError::Invalid(
                "неполный идентификатор серверного черновика".into(),
            )),
        };
        result.map(|location| {
            location.map(|(uid_validity, uid)| DraftCopyLocation { uid_validity, uid })
        })
    })
}

fn delete_draft_blocking(request: &DraftCopyRequest, roots: &RootCertStore) -> CoreResult<bool> {
    with_authenticated_session(
        &request.endpoint,
        &request.credentials,
        roots,
        |session| match (&request.operation_id, &request.content_fingerprint) {
            (Some(operation_id), Some(fingerprint)) => session.delete_draft_copy_verified(
                &request.mailbox_remote_key,
                &request.message_id,
                (operation_id, fingerprint),
                request.known_uid,
                request.known_uid_validity,
                request.allow_search_fallback,
            ),
            (None, None) => session.delete_draft_copy(
                &request.mailbox_remote_key,
                &request.message_id,
                request.known_uid,
                request.known_uid_validity,
                request.allow_search_fallback,
            ),
            _ => Err(CoreError::Invalid(
                "неполный идентификатор серверного черновика".into(),
            )),
        },
    )
}

fn fetch_flags_blocking(
    request: &FetchFlagsRequest,
    roots: &RootCertStore,
) -> CoreResult<Vec<RemoteFlags>> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        let selected = session.select_mailbox(&request.mailbox_remote_key)?;
        if selected.exists == 0 {
            return Ok(Vec::new());
        }
        let rows = session.uid_fetch_flags()?;
        Ok(rows
            .into_iter()
            .map(|(uid, flags)| RemoteFlags { uid, flags })
            .collect())
    })
}

fn fetch_uid_index_blocking(
    request: &FetchFlagsRequest,
    roots: &RootCertStore,
) -> CoreResult<UidIndex> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        let selected = session.select_mailbox(&request.mailbox_remote_key)?;
        let uids: Vec<u32> = if selected.exists == 0 {
            Vec::new()
        } else {
            session
                .uid_fetch_flags()?
                .into_iter()
                .map(|(uid, _)| uid)
                .collect()
        };
        if uids.len() != selected.exists as usize {
            return Err(CoreError::Protocol(
                "список IMAP UID получен не полностью".into(),
            ));
        }
        Ok(UidIndex {
            uid_validity: selected.uid_validity,
            uid_next: selected.uid_next,
            uids,
        })
    })
}

fn idle_blocking(
    request: &IdleWatchRequest,
    roots: &RootCertStore,
) -> CoreResult<IdleCycleOutcome> {
    with_authenticated_session(&request.endpoint, &request.credentials, roots, |session| {
        if request.cancel.load(Ordering::SeqCst) {
            return Ok(IdleCycleOutcome::Finished { notified: false });
        }
        let caps = session.capabilities()?;
        if !proto::capabilities_support_idle(&caps) {
            return Ok(IdleCycleOutcome::Unsupported);
        }
        session.select_mailbox(&request.mailbox_remote_key)?;
        let _ = session
            .stream()
            .sock
            .set_read_timeout(Some(request.poll_timeout));
        session.idle_begin()?;
        let started = std::time::Instant::now();
        let mut notified = false;
        let mut server_ended = false;
        loop {
            if request.cancel.load(Ordering::SeqCst) {
                break;
            }
            if started.elapsed() >= request.max_idle {
                break;
            }
            match session.idle_poll()? {
                IdleEvent::Changed => {
                    notified = true;
                    break;
                }
                IdleEvent::ServerEnded => {
                    server_ended = true;
                    break;
                }
                IdleEvent::Timeout | IdleEvent::Other => {}
            }
        }
        if !server_ended {
            session.idle_done()?;
        }
        Ok(IdleCycleOutcome::Finished { notified })
    })
}

#[async_trait]
impl ImapIdle for ImapClient {
    async fn idle_cycle(&self, request: IdleWatchRequest) -> CoreResult<IdleCycleOutcome> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || idle_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи IDLE".into()))?
    }
}

#[async_trait]
impl ImapFetch for ImapClient {
    async fn fetch_since(&self, request: FetchRequest) -> CoreResult<FetchOutcome> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || fetch_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи получения почты".into()))?
    }

    async fn fetch_uid_index(&self, request: FetchFlagsRequest) -> CoreResult<UidIndex> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || fetch_uid_index_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи списка UID".into()))?
    }

    async fn mark_seen(&self, request: StoreSeenRequest) -> CoreResult<()> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || mark_seen_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи установки флага".into()))?
    }

    async fn mark_seen_many(&self, request: StoreFlagsRequest) -> CoreResult<()> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || mark_seen_many_blocking(&request, &roots))
            .await
            .map_err(|_| {
                CoreError::Connection("внутренняя ошибка задачи установки флагов".into())
            })?
    }

    async fn move_messages(&self, request: MoveRequest) -> CoreResult<()> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || move_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи перемещения".into()))?
    }

    async fn delete_messages(&self, request: DeleteRequest) -> CoreResult<()> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || delete_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи удаления".into()))?
    }

    async fn locate_draft_copy(
        &self,
        request: DraftCopyRequest,
    ) -> CoreResult<Option<DraftCopyLocation>> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || locate_draft_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка поиска черновика".into()))?
    }

    async fn delete_draft_copy(&self, request: DraftCopyRequest) -> CoreResult<bool> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || delete_draft_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка удаления черновика".into()))?
    }

    async fn fetch_flags(&self, request: FetchFlagsRequest) -> CoreResult<Vec<RemoteFlags>> {
        let roots = self.roots.clone();
        tokio::task::spawn_blocking(move || fetch_flags_blocking(&request, &roots))
            .await
            .map_err(|_| CoreError::Connection("внутренняя ошибка задачи сверки флагов".into()))?
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn request(last_uid: Option<u32>) -> FetchRequest {
        FetchRequest {
            endpoint: ImapEndpoint {
                host: "example.invalid".into(),
                port: 993,
                security: ImapSecurity::Tls,
            },
            credentials: ImapCredentials {
                username: "test".into(),
                password: "test".into(),
            },
            mailbox_remote_key: "INBOX".into(),
            known_uid_validity: Some(7),
            last_uid,
            reset_batch_size: 16,
            uid_range: None,
        }
    }

    fn selected(exists: u32, uid_next: u32) -> SelectedMailbox {
        SelectedMailbox {
            uid_validity: 7,
            uid_next,
            exists,
        }
    }

    #[test]
    fn повторная_синхронизация_не_посылает_fetch_тела() {
        let req = request(Some(10));
        let mut session = Session::new(Cursor::new(Vec::new()));
        let result = fetch_selected(&mut session, &req, selected(1, 11)).unwrap();
        assert!(result.messages.is_empty());
        assert_eq!(result.uid_next, 11);
        assert!(session.into_inner().into_inner().is_empty());
        assert_eq!(body_fetch_range(&req, &selected(5, 11)).unwrap(), None);
    }

    #[test]
    fn новые_uid_и_разрывы_не_захватывают_старое_письмо() {
        let req = request(Some(10));
        let end = u32::MAX;
        assert_eq!(
            body_fetch_range(&req, &selected(1, 12)).unwrap(),
            Some(format!("11:{end}"))
        );
        assert_eq!(
            body_fetch_range(&req, &selected(2, 20)).unwrap(),
            Some(format!("11:{end}"))
        );
        // A server without UIDNEXT still receives an ascending numeric range.
        assert_eq!(
            body_fetch_range(&req, &selected(1, 0)).unwrap(),
            Some(format!("11:{end}"))
        );
    }

    #[test]
    fn начальная_синхронизация_пустая_папка_и_одно_письмо() {
        let req = request(None);
        assert_eq!(body_fetch_range(&req, &selected(0, 1)).unwrap(), None);
        assert_eq!(
            body_fetch_range(&req, &selected(1, 8)).unwrap(),
            Some("1:*".into())
        );
    }

    #[test]
    fn смена_uidvalidity_и_явный_диапазон_имеют_приоритет() {
        let mut req = request(Some(10));
        req.known_uid_validity = Some(6);
        assert_eq!(
            body_fetch_range(&req, &selected(1, 1)).unwrap(),
            Some("1:16".into())
        );
        req.uid_range = Some((1_000_000, 1_000_000));
        assert_eq!(
            body_fetch_range(&req, &selected(1, 1)).unwrap(),
            Some("1000000:1000000".into())
        );
        req.uid_range = Some((0, 1));
        assert!(body_fetch_range(&req, &selected(1, 1)).is_err());
    }

    #[test]
    fn uidnext_после_select_и_граница_u32() {
        let req = request(Some(10));
        assert_eq!(body_fetch_range(&req, &selected(1, 11)).unwrap(), None);
        assert_eq!(
            body_fetch_range(&req, &selected(2, 12)).unwrap(),
            Some(format!("11:{}", u32::MAX))
        );
        let req = request(Some(u32::MAX));
        assert_eq!(body_fetch_range(&req, &selected(1, 0)).unwrap(), None);
    }
}
