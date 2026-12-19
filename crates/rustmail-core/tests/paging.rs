//! Пагинация и сортировка списка писем на папке больше 200 элементов.

mod common;

use std::collections::HashSet;

use common::*;
use rustmail_core::adapters::sqlite::{
    MailboxRepo, MessageCursor, MessageFilter, MessageRepo, MessageSort, NewMailbox,
};
use rustmail_core::CoreError;

const TOTAL: usize = 460;

/// Папка «Рассылки» с 460 письмами. Даты идут парами (одинаковые даты),
/// непрочитанные — преимущественно за пределами первой страницы.
async fn seed_folders() -> (TempEnv, i64, Vec<i64>) {
    let env = TempEnv::new("paging").await;
    let accounts = rustmail_core::adapters::sqlite::AccountRepo::new(env.pool.clone());
    accounts.create(&sample_account("acc-1")).await.unwrap();
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let mailbox = mailboxes
        .create(&NewMailbox {
            name: "Рассылки".into(),
            remote_key: "Newsletters".into(),
            ..sample_mailbox("acc-1", "Newsletters")
        })
        .await
        .unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let mut ids = Vec::new();
    for index in 0..TOTAL {
        let uid = index as i64 + 1;
        let mut message = new_message("acc-1", &format!("Тема {index:03}"), "Алиса", uid);
        // Пары писем с одинаковой датой: проверка стабильного ключа (id).
        message.sent_at = 1_700_000_000 + (index as i64 / 2) * 60;
        // Самые новые 200 (индексы 260..459) прочитаны; 240 старых — непрочитаны,
        // то есть все непрочитанные лежат за пределами первой страницы.
        message.flags = if index < 240 { 0 } else { 1 };
        if index == 5 || index == 6 {
            message.sent_at = 0; // отсутствующая дата
        }
        let record = repo.create(&message).await.unwrap();
        repo.add_label(record.id, mailbox.id).await.unwrap();
        ids.push(record.id);
    }
    (env, mailbox.id, ids)
}

async fn collect_all(
    repo: &MessageRepo,
    mailbox_id: i64,
    sort: MessageSort,
    page_size: i64,
) -> (Vec<i64>, usize) {
    let mut cursor: Option<MessageCursor> = None;
    let mut out = Vec::new();
    let mut pages = 0;
    loop {
        let (rows, has_more) = repo
            .list_page(mailbox_id, sort, cursor.as_ref(), page_size)
            .await
            .unwrap();
        pages += 1;
        assert!(pages < 1000, "пагинация не завершилась");
        out.extend(rows.iter().map(|row| row.id));
        if !has_more {
            break;
        }
        cursor = Some(MessageRepo::cursor_from(sort, rows.last().unwrap()));
    }
    (out, pages)
}

#[tokio::test]
async fn pages_cover_all_messages_without_duplicates_or_gaps() {
    let (env, mailbox_id, ids) = seed_folders().await;
    let repo = MessageRepo::new(env.pool.clone());
    let sorts = [
        MessageSort::Newest,
        MessageSort::Oldest,
        MessageSort::UnreadFirst,
        MessageSort::ReadFirst,
        MessageSort::SenderAz,
        MessageSort::SubjectAz,
    ];
    for sort in sorts {
        // Нечётный размер страницы ломает «ровные» границы и проверяет курсор.
        let (all, pages) = collect_all(&repo, mailbox_id, sort, 37).await;
        assert!(
            pages > 10,
            "{sort:?}: ожидалось много страниц, получено {pages}"
        );
        let unique: HashSet<i64> = all.iter().copied().collect();
        assert_eq!(all.len(), TOTAL, "{sort:?}: дубликаты на границах страниц");
        assert_eq!(unique.len(), TOTAL, "{sort:?}: пропущены письма");
        let expected: HashSet<i64> = ids.iter().copied().collect();
        assert_eq!(unique, expected, "{sort:?}: состав писем отличается");
    }
    env.cleanup().await;
}

#[tokio::test]
async fn newest_first_page_hides_unread_but_count_is_exact() {
    let (env, mailbox_id, _) = seed_folders().await;
    let repo = MessageRepo::new(env.pool.clone());

    let (first, has_more) = repo
        .list_page(mailbox_id, MessageSort::Newest, None, 200)
        .await
        .unwrap();
    assert_eq!(first.len(), 200);
    assert!(has_more, "после первой страницы должны оставаться письма");
    assert!(
        first.iter().all(|row| row.flags & 1 == 1),
        "первая страница (200 самых новых) прочитана"
    );

    let (total, unread) = repo.count_by_mailbox(mailbox_id).await.unwrap();
    assert_eq!(total, TOTAL as i64);
    assert_eq!(
        unread, 240,
        "счётчик непрочитанных считает всю папку, не страницу"
    );

    // Непрочитанные письма находятся именно за пределами первой страницы.
    let (all, _) = collect_all(&repo, mailbox_id, MessageSort::Newest, 200).await;
    let rows = repo
        .list_page(mailbox_id, MessageSort::Newest, None, 500)
        .await
        .unwrap()
        .0;
    assert_eq!(all.len(), TOTAL);
    let unread_after_200 = rows[200..].iter().filter(|row| row.flags & 1 == 0).count();
    assert_eq!(unread_after_200, 240);
    assert!(first.iter().all(|row| row.flags & 1 == 1));

    env.cleanup().await;
}

#[tokio::test]
async fn sort_order_rules() {
    let (env, mailbox_id, ids) = seed_folders().await;
    let repo = MessageRepo::new(env.pool.clone());

    // Новые: дата по убыванию; отсутствующая дата — в конце; одинаковые даты — по id DESC.
    let (newest, _) = collect_all(&repo, mailbox_id, MessageSort::Newest, 500).await;
    assert_eq!(newest.len(), TOTAL);
    let tail: Vec<i64> = newest[newest.len() - 2..].to_vec();
    let mut expected_tail = vec![ids[6], ids[5]];
    expected_tail.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(tail, expected_tail, "письма без даты — в конце, id DESC");

    // Старые: обратный порядок дат, отсутствующая дата всё равно в конце;
    // внутри равных дат — id ASC.
    let (oldest, _) = collect_all(&repo, mailbox_id, MessageSort::Oldest, 500).await;
    assert_eq!(
        oldest[oldest.len() - 2..].to_vec(),
        vec![ids[5], ids[6]],
        "письма без даты — в конце, id ASC"
    );
    let date_of = |id: i64| {
        let index = ids.iter().position(|known| *known == id).unwrap();
        let sent = 1_700_000_000 + (index as i64 / 2) * 60;
        if index == 5 || index == 6 {
            0
        } else {
            sent
        }
    };
    let positions: Vec<i64> = oldest
        .iter()
        .take(TOTAL - 2)
        .map(|id| date_of(*id))
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] <= pair[1]),
        "старые: дата по возрастанию"
    );

    // Непрочитанные: сначала непрочитанные, внутри группы — новые сверху.
    let (unread_first, _) = collect_all(&repo, mailbox_id, MessageSort::UnreadFirst, 500).await;
    let (rows, _) = repo
        .list_page(mailbox_id, MessageSort::UnreadFirst, None, 500)
        .await
        .unwrap();
    assert_eq!(rows.len(), TOTAL);
    let first_read_pos = rows.iter().position(|row| row.flags & 1 == 1).unwrap();
    assert!(rows[..first_read_pos].iter().all(|row| row.flags & 1 == 0));
    assert!(rows[first_read_pos..].iter().all(|row| row.flags & 1 == 1));
    let unread_dates: Vec<i64> = rows[..first_read_pos]
        .iter()
        .filter(|row| row.sent_at > 0)
        .map(|row| row.sent_at)
        .collect();
    assert!(
        unread_dates.windows(2).all(|pair| pair[0] >= pair[1]),
        "внутри непрочитанных — сначала новые"
    );
    assert_eq!(unread_first.len(), TOTAL);

    // Прочитанные: сначала прочитанные, внутри — новые сверху.
    let (read_rows, _) = repo
        .list_page(mailbox_id, MessageSort::ReadFirst, None, 500)
        .await
        .unwrap();
    let first_unread_pos = read_rows.iter().position(|row| row.flags & 1 == 0).unwrap();
    assert!(read_rows[..first_unread_pos]
        .iter()
        .all(|row| row.flags & 1 == 1));
    assert!(read_rows[first_unread_pos..]
        .iter()
        .all(|row| row.flags & 1 == 0));

    env.cleanup().await;
}

#[tokio::test]
async fn text_sorts_handle_russian_and_english() {
    let env = TempEnv::new("paging-text").await;
    let (_, mailbox) = seed_account_mailbox(&env.pool, "acc-1").await;
    let repo = MessageRepo::new(env.pool.clone());
    let senders = [
        ("Борис", "Яблоко"),
        ("alice", "apple"),
        ("Ёлка", "ёжик"),
        ("Zoe", "Zebra"),
        ("Анна", "арбуз"),
        ("Борис", "Ананас"),
    ];
    for (index, (sender, subject)) in senders.iter().enumerate() {
        let mut message = new_message("acc-1", subject, sender, index as i64 + 1);
        message.from_addr = (*sender).to_string();
        message.sent_at = 1_700_000_000 + (senders.len() - index) as i64;
        let record = repo.create(&message).await.unwrap();
        repo.add_label(record.id, mailbox.id).await.unwrap();
    }

    let (by_sender, _) = repo
        .list_page(mailbox.id, MessageSort::SenderAz, None, 50)
        .await
        .unwrap();
    let sender_order: Vec<&str> = by_sender.iter().map(|row| row.from_addr.as_str()).collect();
    // Латиница раньше кириллицы; внутри — без учёта регистра, ё после е.
    assert_eq!(
        sender_order,
        vec!["alice", "Zoe", "Анна", "Борис", "Борис", "Ёлка"]
    );
    // Одинаковый отправитель «Борис»: сначала более новое письмо (Яблоко).
    let boris: Vec<&str> = by_sender
        .iter()
        .filter(|row| row.from_addr == "Борис")
        .map(|row| row.subject.as_str())
        .collect();
    assert_eq!(boris, vec!["Яблоко", "Ананас"]);

    let (by_subject, _) = repo
        .list_page(mailbox.id, MessageSort::SubjectAz, None, 50)
        .await
        .unwrap();
    let subject_order: Vec<&str> = by_subject.iter().map(|row| row.subject.as_str()).collect();
    assert_eq!(
        subject_order,
        vec!["apple", "Zebra", "Ананас", "арбуз", "Яблоко", "ёжик"]
    );

    env.cleanup().await;
}

#[tokio::test]
async fn new_messages_after_sync_do_not_duplicate_or_skip() {
    let (env, mailbox_id, _) = seed_folders().await;
    let repo = MessageRepo::new(env.pool.clone());
    let (first, _) = repo
        .list_page(mailbox_id, MessageSort::Newest, None, 100)
        .await
        .unwrap();
    let cursor = MessageRepo::cursor_from(MessageSort::Newest, first.last().unwrap());

    // Синхронизация добавила новое письмо в начало списка.
    let mut fresh = new_message("acc-1", "Свежее", "Алиса", 9999);
    fresh.sent_at = 1_900_000_000;
    let added = repo.create(&fresh).await.unwrap();
    repo.add_label(added.id, mailbox_id).await.unwrap();

    let (second, has_more) = repo
        .list_page(mailbox_id, MessageSort::Newest, Some(&cursor), 100)
        .await
        .unwrap();
    assert!(has_more);
    assert_eq!(second.len(), 100);
    assert!(
        second.iter().all(|row| row.id != added.id),
        "новое письмо не попадает на вторую страницу"
    );
    let first_ids: HashSet<i64> = first.iter().map(|row| row.id).collect();
    assert!(
        second.iter().all(|row| !first_ids.contains(&row.id)),
        "старая страница не повторяется"
    );
    // Без курсора новое письмо первое.
    let (restarted, _) = repo
        .list_page(mailbox_id, MessageSort::Newest, None, 1)
        .await
        .unwrap();
    assert_eq!(restarted[0].id, added.id);

    env.cleanup().await;
}

#[tokio::test]
async fn cursor_of_another_sort_or_mailbox_is_rejected() {
    let (env, mailbox_id, _) = seed_folders().await;
    let repo = MessageRepo::new(env.pool.clone());
    let (first, _) = repo
        .list_page(mailbox_id, MessageSort::Newest, None, 10)
        .await
        .unwrap();
    let cursor = MessageRepo::cursor_from(MessageSort::Newest, first.last().unwrap());
    let result = repo
        .list_page(mailbox_id, MessageSort::Oldest, Some(&cursor), 10)
        .await;
    assert!(matches!(result, Err(CoreError::Invalid(_))));

    let restored = MessageCursor::decode(&cursor.encode()).unwrap();
    assert_eq!(restored, cursor);

    env.cleanup().await;
}

/// Папка «Входящие» со смесью прочитанных/непрочитанных и писем с вложениями.
/// Возвращает (env, inbox_id, other_id, [(id, read, has_attachments, folder)]).
async fn seed_filtered() -> (TempEnv, i64, i64, Vec<(i64, bool, bool, &'static str)>) {
    let env = TempEnv::new("filter").await;
    let accounts = rustmail_core::adapters::sqlite::AccountRepo::new(env.pool.clone());
    accounts.create(&sample_account("acc-1")).await.unwrap();
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let inbox = mailboxes
        .create(&NewMailbox {
            name: "Входящие".into(),
            remote_key: "INBOX".into(),
            role: "inbox".into(),
            ..sample_mailbox("acc-1", "INBOX")
        })
        .await
        .unwrap();
    let other = mailboxes
        .create(&NewMailbox {
            name: "Рассылки".into(),
            remote_key: "Newsletters".into(),
            ..sample_mailbox("acc-1", "Newsletters")
        })
        .await
        .unwrap();
    let repo = MessageRepo::new(env.pool.clone());
    let mut rows = Vec::new();
    for index in 0..90usize {
        let uid = index as i64 + 1;
        let mut message = new_message("acc-1", &format!("Тема {index:03}"), "Алиса", uid);
        message.sent_at = 1_700_000_000 + (index as i64 / 3) * 60;
        let read = index % 3 != 0;
        let has_attachments = index % 4 == 0;
        message.flags = if read { 1 } else { 0 };
        message.has_attachments = has_attachments;
        let record = repo.create(&message).await.unwrap();
        let (mailbox_id, folder) = if index % 5 == 0 {
            (other.id, "other")
        } else {
            (inbox.id, "inbox")
        };
        repo.add_label(record.id, mailbox_id).await.unwrap();
        rows.push((record.id, read, has_attachments, folder));
    }
    (env, inbox.id, other.id, rows)
}

fn filter_matches(filter: MessageFilter, read: bool, has_attachments: bool) -> bool {
    match filter {
        MessageFilter::All => true,
        MessageFilter::Unread => !read,
        MessageFilter::Read => read,
        MessageFilter::WithAttachments => has_attachments,
        MessageFilter::WithoutAttachments => !has_attachments,
    }
}

async fn collect_filtered(
    repo: &MessageRepo,
    mailbox_id: i64,
    sort: MessageSort,
    filter: MessageFilter,
    page_size: i64,
) -> Vec<i64> {
    let mut cursor: Option<MessageCursor> = None;
    let mut out = Vec::new();
    let mut pages = 0;
    loop {
        let (rows, has_more) = repo
            .list_page_filtered(mailbox_id, sort, filter, cursor.as_ref(), page_size)
            .await
            .unwrap();
        pages += 1;
        assert!(pages < 1000, "пагинация не завершилась");
        out.extend(rows.iter().map(|row| row.id));
        if !has_more {
            break;
        }
        cursor = Some(MessageRepo::cursor_from_filtered(
            sort,
            filter,
            rows.last().unwrap(),
        ));
    }
    out
}

#[tokio::test]
async fn every_filter_with_every_sort_has_no_gaps_or_duplicates() {
    let (env, inbox_id, _other_id, rows) = seed_filtered().await;
    let repo = MessageRepo::new(env.pool.clone());
    let filters = [
        MessageFilter::All,
        MessageFilter::Unread,
        MessageFilter::Read,
        MessageFilter::WithAttachments,
        MessageFilter::WithoutAttachments,
    ];
    let sorts = [
        MessageSort::Newest,
        MessageSort::Oldest,
        MessageSort::UnreadFirst,
        MessageSort::ReadFirst,
        MessageSort::SenderAz,
        MessageSort::SubjectAz,
    ];
    for filter in filters {
        let expected: HashSet<i64> = rows
            .iter()
            .filter(|(_, read, has_att, folder)| {
                *folder == "inbox" && filter_matches(filter, *read, *has_att)
            })
            .map(|(id, _, _, _)| *id)
            .collect();
        assert!(!expected.is_empty(), "{filter:?}: пустая выборка");
        for sort in sorts {
            let paged = collect_filtered(&repo, inbox_id, sort, filter, 5).await;
            let unique: HashSet<i64> = paged.iter().copied().collect();
            assert_eq!(
                paged.len(),
                unique.len(),
                "{filter:?}/{sort:?}: дубликаты между страницами"
            );
            assert_eq!(
                unique, expected,
                "{filter:?}/{sort:?}: пропуски или лишние письма"
            );
            let (full, _) = repo
                .list_page_filtered(inbox_id, sort, filter, None, 500)
                .await
                .unwrap();
            let full_ids: Vec<i64> = full.iter().map(|row| row.id).collect();
            assert_eq!(paged, full_ids, "{filter:?}/{sort:?}: порядок страниц");
        }
    }
    env.cleanup().await;
}

#[tokio::test]
async fn with_and_without_attachments_partition_folder() {
    let (env, inbox_id, _other_id, _rows) = seed_filtered().await;
    let repo = MessageRepo::new(env.pool.clone());
    let with = collect_filtered(
        &repo,
        inbox_id,
        MessageSort::Newest,
        MessageFilter::WithAttachments,
        4,
    )
    .await;
    let without = collect_filtered(
        &repo,
        inbox_id,
        MessageSort::Newest,
        MessageFilter::WithoutAttachments,
        4,
    )
    .await;
    let all = collect_filtered(&repo, inbox_id, MessageSort::Newest, MessageFilter::All, 4).await;
    let union: HashSet<i64> = with.iter().chain(without.iter()).copied().collect();
    assert!(with.iter().all(|id| !without.contains(id)));
    assert_eq!(union, all.iter().copied().collect::<HashSet<_>>());
    assert_eq!(with.len() + without.len(), all.len());
    for id in &with {
        let record = repo.get(*id).await.unwrap().unwrap();
        assert!(record.has_attachments);
    }
    for id in &without {
        let record = repo.get(*id).await.unwrap().unwrap();
        assert!(!record.has_attachments);
    }
    env.cleanup().await;
}

#[tokio::test]
async fn cursor_from_another_filter_is_rejected() {
    let (env, inbox_id, _other_id, _rows) = seed_filtered().await;
    let repo = MessageRepo::new(env.pool.clone());
    let (first, _) = repo
        .list_page_filtered(inbox_id, MessageSort::Newest, MessageFilter::All, None, 5)
        .await
        .unwrap();
    let cursor = MessageRepo::cursor_from_filtered(
        MessageSort::Newest,
        MessageFilter::All,
        first.last().unwrap(),
    );
    let restored = MessageCursor::decode(&cursor.encode()).unwrap();
    assert_eq!(restored.filter, MessageFilter::All);

    let result = repo
        .list_page_filtered(
            inbox_id,
            MessageSort::Newest,
            MessageFilter::WithAttachments,
            Some(&cursor),
            5,
        )
        .await;
    assert!(matches!(result, Err(CoreError::Invalid(_))));

    let ok = repo
        .list_page_filtered(
            inbox_id,
            MessageSort::Newest,
            MessageFilter::All,
            Some(&restored),
            5,
        )
        .await
        .unwrap();
    assert!(!ok.0.is_empty());

    // Старый курсор без поля filter декодируется как «все письма».
    let value: serde_json::Value = serde_json::from_str(&cursor.encode()).unwrap();
    let mut object = value.as_object().unwrap().clone();
    object.remove("filter");
    let legacy_json = serde_json::to_string(&serde_json::Value::Object(object)).unwrap();
    let decoded = MessageCursor::decode(&legacy_json).unwrap();
    assert_eq!(decoded.filter, MessageFilter::All);

    env.cleanup().await;
}

#[tokio::test]
async fn filter_is_isolated_per_folder() {
    let (env, inbox_id, other_id, rows) = seed_filtered().await;
    let repo = MessageRepo::new(env.pool.clone());
    let inbox_expected: HashSet<i64> = rows
        .iter()
        .filter(|(_, _, has_att, folder)| *folder == "inbox" && *has_att)
        .map(|(id, _, _, _)| *id)
        .collect();
    let other_expected: HashSet<i64> = rows
        .iter()
        .filter(|(_, _, has_att, folder)| *folder == "other" && *has_att)
        .map(|(id, _, _, _)| *id)
        .collect();
    assert!(!other_expected.is_empty());

    let inbox = collect_filtered(
        &repo,
        inbox_id,
        MessageSort::Newest,
        MessageFilter::WithAttachments,
        3,
    )
    .await;
    let other = collect_filtered(
        &repo,
        other_id,
        MessageSort::Newest,
        MessageFilter::WithAttachments,
        3,
    )
    .await;
    assert_eq!(
        inbox.iter().copied().collect::<HashSet<_>>(),
        inbox_expected
    );
    assert_eq!(
        other.iter().copied().collect::<HashSet<_>>(),
        other_expected
    );

    // Переключение папки со свежим курсором не тянет письма соседней папки.
    let (fresh, _) = repo
        .list_page_filtered(
            other_id,
            MessageSort::Oldest,
            MessageFilter::WithAttachments,
            None,
            50,
        )
        .await
        .unwrap();
    assert_eq!(
        fresh.iter().map(|row| row.id).collect::<HashSet<_>>(),
        other_expected
    );
    env.cleanup().await;
}
