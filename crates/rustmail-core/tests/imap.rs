//! Интеграционные проверки IMAP-адаптера на локальном TCP-сервере без сети.
//! Реальные почтовые серверы не используются; пароль в фикстурах фиктивный.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustmail_core::adapters::ImapClient;
use rustmail_core::domain::account::ImapSecurity;
use rustmail_core::ports::imap::{ImapCredentials, ImapEndpoint, ImapProbe};
use rustmail_core::CoreError;

const FAKE_PASSWORD: &str = "fixture-password-not-real";

fn endpoint(port: u16, security: ImapSecurity) -> ImapEndpoint {
    ImapEndpoint {
        host: "127.0.0.1".into(),
        port,
        security,
    }
}

fn credentials() -> ImapCredentials {
    ImapCredentials {
        username: "test@example.com".into(),
        password: FAKE_PASSWORD.into(),
    }
}

fn spawn_plain_imap_server() -> (u16, Arc<Mutex<Vec<String>>>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let received_clone = received.clone();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut writer = stream.try_clone().unwrap();
        writer
            .write_all(b"* OK [CAPABILITY IMAP4rev1] plain test server ready\r\n")
            .unwrap();
        writer.flush().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let trimmed = line.trim_end().to_string();
            received_clone.lock().unwrap().push(trimmed.clone());
            let tag = trimmed.split_whitespace().next().unwrap_or("").to_string();
            if trimmed.to_ascii_uppercase().ends_with("CAPABILITY") {
                let _ = writer.write_all(
                    format!("* CAPABILITY IMAP4rev1\r\n{tag} OK CAPABILITY completed\r\n")
                        .as_bytes(),
                );
            } else if trimmed.to_ascii_uppercase().ends_with("LOGOUT") {
                let _ = writer.write_all(format!("* BYE bye\r\n{tag} OK LOGOUT\r\n").as_bytes());
                let _ = writer.flush();
                break;
            } else {
                let _ = writer.write_all(format!("{tag} NO not allowed\r\n").as_bytes());
            }
            let _ = writer.flush();
            line.clear();
        }
    });
    (port, received, handle)
}

#[tokio::test]
async fn connection_refused_is_reported_as_connection_error_without_password() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let client = ImapClient::new();
    let err = client
        .probe(&endpoint(port, ImapSecurity::Tls), &credentials())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Connection(_)), "получено: {err:?}");
    assert!(!err.to_string().contains(FAKE_PASSWORD));
    assert!(!format!("{err:?}").contains(FAKE_PASSWORD));
}

#[tokio::test]
async fn starttls_is_required_and_password_is_not_sent_over_plaintext() {
    let (port, received, handle) = spawn_plain_imap_server();

    let client = ImapClient::new();
    let err = client
        .probe(&endpoint(port, ImapSecurity::StartTls), &credentials())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Tls(_)), "получено: {err:?}");

    handle.join().unwrap();
    let lines = received.lock().unwrap().clone();
    assert!(
        lines.iter().any(|l| l.contains("CAPABILITY")),
        "ожидался CAPABILITY до STARTTLS: {lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.to_ascii_uppercase().contains("LOGIN")),
        "LOGIN не должен отправляться без TLS: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains(FAKE_PASSWORD)),
        "пароль утёк в открытую сеть"
    );
}

#[tokio::test]
async fn implicit_tls_rejects_plaintext_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"* OK plaintext server speaking\r\n");
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    let client = ImapClient::new();
    let err = client
        .probe(&endpoint(port, ImapSecurity::Tls), &credentials())
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::Tls(_) | CoreError::Connection(_)),
        "получено: {err:?}"
    );
    assert!(!err.to_string().contains(FAKE_PASSWORD));
    handle.join().unwrap();
}

#[tokio::test]
async fn local_plain_server_never_receives_login_for_implicit_tls() {
    // Явный контроль: при ошибке TLS-рукопожатия клиент не переходит к LOGIN.
    let (port, received, handle) = spawn_plain_imap_server();
    let client = ImapClient::new();
    let _ = client
        .probe(&endpoint(port, ImapSecurity::Tls), &credentials())
        .await
        .unwrap_err();
    drop(handle);
    let lines = received.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.contains(FAKE_PASSWORD)));
}
