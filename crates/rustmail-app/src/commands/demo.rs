//! Демонстрационные данные Этапа 1: пока в приложении нет БД и синхронизации,
//! интерфейс показывает заранее заданный снимок ящика.
//!
//! Это единственное место с фиктивными письмами. Команда удаляется вместе с
//! появлением реальной загрузки из базы (Этап 5), а контракт `DemoSnapshot`
//! остаётся ориентиром для IPC-структур.

use chrono::{DateTime, TimeZone, Utc};
use rustmail_core::domain::{
    Account, AccountId, Address, AuthKind, Mailbox, MailboxId, MailboxRole, ProviderKind,
};
use serde::Serialize;

use super::html::frame_document;
use super::CommandError;

#[derive(Debug, Serialize)]
pub struct DemoSnapshot {
    pub account: Account,
    pub folders: Vec<FolderView>,
    pub messages: Vec<MessageView>,
    pub body: MessageBodyView,
}

#[derive(Debug, Serialize)]
pub struct FolderView {
    pub mailbox: Mailbox,
    pub unread: u32,
}

#[derive(Debug, Serialize)]
pub struct MessageView {
    pub id: i64,
    pub folder_id: i64,
    pub from: Address,
    pub subject: String,
    pub snippet: String,
    pub sent_at: DateTime<Utc>,
    pub is_unread: bool,
    pub has_attachments: bool,
}

/// Тело письма для просмотра. `html` — готовый документ с CSP, собранный
/// `frame_document`; `None` означает, что показывается только `text`.
#[derive(Debug, Serialize)]
pub struct MessageBodyView {
    pub id: i64,
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub sent_at: DateTime<Utc>,
    pub text: String,
    /// Документ не входит в снимок списка: его отдаёт только `message_body`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// Имена файлов: демонстрационная заглушка. Полноценная система вложений
    /// появляется на Этапе 5 (`attachments` в docs/architecture.md).
    pub attachments: Vec<String>,
}

#[tauri::command]
pub fn mailbox_snapshot() -> Result<DemoSnapshot, CommandError> {
    let account = account();

    Ok(DemoSnapshot {
        folders: folders(&account),
        messages: messages(),
        body: body(),
        account,
    })
}

#[cfg(test)]
pub fn message_body(message_id: i64) -> Result<MessageBodyView, CommandError> {
    bodies()
        .into_iter()
        .find(|body| body.id == message_id)
        .ok_or_else(|| CommandError::new("not_found", format!("письмо {message_id} не найдено")))
}

fn account() -> Account {
    Account {
        id: AccountId(1),
        provider: ProviderKind::Imap,
        auth: AuthKind::Password,
        email: "demo@rustmail.local".to_string(),
        display_name: "Демо-аккаунт".to_string(),
    }
}

fn folders(account: &Account) -> Vec<FolderView> {
    let folder = |id: i64, name: &str, role: MailboxRole| FolderView {
        mailbox: Mailbox {
            id: MailboxId(id),
            account_id: account.id,
            name: name.to_string(),
            role,
        },
        unread: 0,
    };

    let mut inbox = folder(1, "Входящие", MailboxRole::Inbox);
    inbox.unread = 2;

    vec![
        inbox,
        folder(2, "Отправленные", MailboxRole::Sent),
        folder(3, "Черновики", MailboxRole::Drafts),
        folder(4, "Архив", MailboxRole::Archive),
        folder(5, "Спам", MailboxRole::Spam),
        folder(6, "Корзина", MailboxRole::Trash),
    ]
}

fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
        .single()
        .expect("демонстрационная дата должна существовать")
}

fn messages() -> Vec<MessageView> {
    vec![
        MessageView {
            id: 1,
            folder_id: 1,
            from: Address {
                name: Some("Анна Петрова".to_string()),
                email: "anna.petrova@example.org".to_string(),
            },
            subject: "Согласование архитектуры RustMail".to_string(),
            snippet: "Отправила правки по разделу про Outbox — посмотри, пожалуйста, до пятницы…"
                .to_string(),
            sent_at: at(14, 9, 12),
            is_unread: true,
            has_attachments: true,
        },
        MessageView {
            id: 2,
            folder_id: 1,
            from: Address {
                name: Some("Сборка релизов".to_string()),
                email: "release-bot@example.org".to_string(),
            },
            subject: "Сборка 0.1.0 прошла успешно".to_string(),
            snippet: "Windows x64, подпись не требуется. Артефакты лежат в общем каталоге…"
                .to_string(),
            sent_at: at(14, 8, 40),
            is_unread: true,
            has_attachments: false,
        },
        MessageView {
            id: 3,
            folder_id: 1,
            from: Address {
                name: Some("Игорь Смирнов".to_string()),
                email: "igor.smirnov@example.org".to_string(),
            },
            subject: "Вопрос по хранению вложений".to_string(),
            snippet: "Если дедупликация по sha256, то как считать ссылки при удалении аккаунта?"
                .to_string(),
            sent_at: at(13, 18, 5),
            is_unread: false,
            has_attachments: false,
        },
        MessageView {
            id: 4,
            folder_id: 1,
            from: Address {
                name: Some("Рассылка Rust Weekly".to_string()),
                email: "digest@example.net".to_string(),
            },
            subject: "Rust Weekly #212: async, sqlx, Tauri".to_string(),
            snippet: "Свежий выпуск: обзор изменений в async-экосистеме и практика на Tauri…"
                .to_string(),
            sent_at: at(13, 7, 30),
            is_unread: false,
            has_attachments: false,
        },
        MessageView {
            id: 5,
            folder_id: 1,
            from: Address {
                name: Some("Мария Кузнецова".to_string()),
                email: "maria.kuznetsova@example.org".to_string(),
            },
            subject: "План на неделю".to_string(),
            snippet: "Свести задачи по этапам 1–2 и проверить, что сборка на чистой машине…"
                .to_string(),
            sent_at: at(12, 16, 45),
            is_unread: false,
            has_attachments: false,
        },
    ]
}

/// Тела строятся из тех же метаданных, что и список, — идентификаторы, темы,
/// отправители и даты не могут разойтись между списком и просмотром.
fn bodies() -> Vec<MessageBodyView> {
    messages()
        .into_iter()
        .map(|message| MessageBodyView {
            id: message.id,
            subject: message.subject,
            from: message.from,
            to: recipients(),
            sent_at: message.sent_at,
            text: body_text(message.id),
            html: body_html(message.id),
            attachments: body_attachments(message.id),
        })
        .collect()
}

fn recipients() -> Vec<Address> {
    vec![Address {
        name: Some("Демо-аккаунт".to_string()),
        email: "demo@rustmail.local".to_string(),
    }]
}

/// Тело для снимка списка: HTML-документ здесь не нужен, снимок его не несёт —
/// просмотр получает документ отдельно, командой `message_body`.
fn body() -> MessageBodyView {
    MessageBodyView {
        html: None,
        ..bodies()
            .into_iter()
            .next()
            .expect("демонстрационное письмо 1 существует")
    }
}

fn body_text(id: i64) -> String {
    match id {
        1 => "Привет!\n\nПосмотрела раздел про Outbox. Логика с состоянием uncertain выглядит верно:\nписьмо остаётся в очереди, автоматического повтора нет, а повторная отправка —\nтолько по кнопке и после предупреждения.\n\nОдин момент: в истории попыток хочется видеть, чем именно закончилась каждая —\nSMTP, найденная копия или решение пользователя. Иначе через месяц непонятно,\nкто сказал «отправлено».\n\nС уважением,\nАнна",
        2 => "Сборка 0.1.0 завершилась успешно.\n\nЦель: Windows x64. Подпись не требуется.\nАртефакты лежат в общем каталоге сборок, изменения в main не затрагивались.\n\nЭто автоматическое сообщение.",
        3 => "Привет!\n\nЕсли дедупликация вложений идёт по sha256, то как считать ссылки при удалении аккаунта?\nНужен ли подсчёт ссылок на блоб или можно удалять вместе с последней ссылкой?\n\nИгорь",
        4 => "Rust Weekly #212\n\nВ выпуске: обзор изменений в async-экосистеме, практика на Tauri 2 и разбор\nошибок, которые чаще всего встречаются при работе с sqlx.\n\nОтписаться можно в настройках рассылки.",
        5 => "Привет!\n\nПлан на неделю: свести задачи по этапам 1–2 и проверить, что сборка на чистой\nмашине проходит без локального кеша. В пятницу коротко созвонимся.\n\nМария",
        _ => "",
    }
    .to_string()
}

fn body_html(id: i64) -> Option<String> {
    match id {
        1 => Some(frame_document(
            "Согласование архитектуры RustMail",
            DEMO_MESSAGE_1_HTML,
        )),
        _ => None,
    }
}

fn body_attachments(id: i64) -> Vec<String> {
    match id {
        1 => vec!["architecture-notes.md".to_string()],
        _ => Vec::new(),
    }
}

/// Доверенная демонстрационная разметка: только текст и ссылки. Скриптов,
/// inline-обработчиков и форм здесь быть не должно — это проверяет тест.
const DEMO_MESSAGE_1_HTML: &str = r#"<h1>Согласование архитектуры RustMail</h1>
<p>Привет!</p>
<p>Посмотрела раздел про Outbox. Логика с состоянием <code>uncertain</code> выглядит верно:
письмо остаётся в очереди, автоматического повтора нет, а повторная отправка — только
по кнопке и после предупреждения.</p>
<p>Один момент: в истории попыток хочется видеть, чем именно закончилась каждая — SMTP,
найденная копия или решение пользователя. Иначе через месяц непонятно, кто сказал
«отправлено».</p>
<p>Черновик раздела: <a href="https://example.org/rustmail/outbox">example.org/rustmail/outbox</a>.</p>
<p>С уважением,<br>Анна</p>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::html::FRAME_CSP;

    #[test]
    fn every_demo_message_has_a_body() {
        for id in 1..=5 {
            let body = message_body(id).expect("демо-письмо имеет тело");
            assert_eq!(body.id, id);
            assert!(!body.subject.is_empty());
            assert!(!body.text.is_empty());
            assert_eq!(body.to.len(), 1);
        }
    }

    #[test]
    fn unknown_id_is_not_found() {
        let error = message_body(999).expect_err("неизвестного письма нет");
        assert_eq!(error.code, "not_found");
    }

    #[test]
    fn snapshot_body_is_demo_message_one() {
        let snapshot = mailbox_snapshot().expect("снимок собирается");
        assert_eq!(snapshot.body.id, 1);
        assert_eq!(snapshot.messages.len(), 5);
    }

    #[test]
    fn snapshot_body_serializes_without_html_key() {
        let snapshot = mailbox_snapshot().expect("снимок собирается");
        assert!(snapshot.body.html.is_none(), "снимок не несёт документ");
        let json = serde_json::to_value(&snapshot.body).expect("тело сериализуется");
        assert!(
            json.get("html").is_none(),
            "в сериализованном body снимка не должно быть ключа html"
        );
    }

    #[test]
    fn first_message_serializes_html_key() {
        let body = message_body(1).expect("письмо 1");
        let json = serde_json::to_value(&body).expect("тело сериализуется");
        let html = json
            .get("html")
            .and_then(|value| value.as_str())
            .expect("у письма 1 в JSON есть html");
        assert!(html.starts_with("<!DOCTYPE html>"));
    }

    #[test]
    fn first_message_has_html_and_others_text_only() {
        let first = message_body(1).expect("письмо 1");
        let html = first.html.as_deref().expect("письмо 1 имеет HTML");
        assert!(html.contains("<a "), "в письме 1 должна быть ссылка");

        for id in 2..=5 {
            let body = message_body(id).expect("демо-письмо имеет тело");
            assert!(body.html.is_none(), "письмо {id} пока только текст");
        }
    }

    #[test]
    fn demo_html_documents_carry_csp() {
        for id in 1..=5 {
            let Some(html) = message_body(id).expect("демо-письмо").html else {
                continue;
            };
            assert!(html.starts_with("<!DOCTYPE html>"));
            assert!(
                html.contains(&format!(
                    "http-equiv=\"Content-Security-Policy\" content=\"{FRAME_CSP}\""
                )),
                "письмо {id}: документ без общей CSP"
            );
        }
    }

    #[test]
    fn demo_html_has_no_scripts_handlers_or_forms() {
        for id in 1..=5 {
            let Some(html) = message_body(id).expect("демо-письмо").html else {
                continue;
            };
            let lower = html.to_lowercase();
            for needle in ["<script", "onclick", "<form", "javascript:"] {
                assert!(
                    !lower.contains(needle),
                    "письмо {id}: в демонстрационном HTML есть {needle}"
                );
            }
        }
    }

    #[test]
    fn attachments_match_has_attachments_flag() {
        for message in messages() {
            let body = message_body(message.id).expect("демо-письмо имеет тело");
            assert_eq!(
                message.has_attachments,
                !body.attachments.is_empty(),
                "флаг has_attachments расходится с телом письма {}",
                message.id
            );
        }
    }
}
