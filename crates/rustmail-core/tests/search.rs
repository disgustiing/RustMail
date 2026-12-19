mod common;

use common::*;
use rustmail_core::adapters::sqlite::{
    build_fts_query, search_messages, MailboxRepo, MessageRepo, SearchFilter,
};

fn filter(limit: i64) -> SearchFilter {
    SearchFilter {
        limit,
        ..Default::default()
    }
}

async fn index_message(
    pool: &sqlx::SqlitePool,
    account_id: &str,
    uid: i64,
    subject: &str,
    sender: &str,
    body: &str,
) -> i64 {
    let repo = MessageRepo::new(pool.clone());
    let msg = repo
        .create(&new_message(account_id, subject, sender, uid))
        .await
        .unwrap();
    repo.upsert_body(msg.id, None, Some(body)).await.unwrap();
    msg.id
}

#[test]
fn fts_query_builder_escapes_user_input() {
    assert_eq!(build_fts_query("  ").as_deref(), None);
    assert_eq!(build_fts_query("привет").as_deref(), Some("\"привет\""));
    assert_eq!(
        build_fts_query("мир труд").as_deref(),
        Some("\"мир\" \"труд\"")
    );
    assert_eq!(build_fts_query("прив*").as_deref(), Some("\"прив\"*"));
    assert_eq!(
        build_fts_query("AND OR NOT NEAR (a:b) \"x\" \"\"").as_deref(),
        Some("\"AND\" \"OR\" \"NOT\" \"NEAR\" \"(a:b)\" \"x\"")
    );
    assert_eq!(build_fts_query("a\"b").as_deref(), Some("\"a\"\"b\""));
}

#[tokio::test]
async fn search_by_subject_sender_body_and_cyrillic() {
    let env = TempEnv::new("search-basic").await;
    seed_account_mailbox(&env.pool, "acc-1").await;

    let subject_id = index_message(
        &env.pool,
        "acc-1",
        1,
        "Годовой отчёт компании",
        "Иван Петров",
        "Текст письма про бюджет",
    )
    .await;
    let sender_id = index_message(
        &env.pool,
        "acc-1",
        2,
        "Встреча",
        "Мария Соколова",
        "Обсудим расписание",
    )
    .await;
    let body_id = index_message(
        &env.pool,
        "acc-1",
        3,
        "Без темы",
        "Сервис уведомлений",
        "Ваш заказ доставлен курьером",
    )
    .await;

    let hits = search_messages(&env.pool, "отчёт", &filter(10))
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.message_id).collect::<Vec<_>>(),
        vec![subject_id]
    );

    let hits = search_messages(&env.pool, "Соколова", &filter(10))
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.message_id).collect::<Vec<_>>(),
        vec![sender_id]
    );

    let hits = search_messages(&env.pool, "курьером", &filter(10))
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.message_id).collect::<Vec<_>>(),
        vec![body_id]
    );

    // Ё и Е: remove_diacritics 2 не сворачивает ё→е в unicode61, но
    // запрос с ё находит запись с ё.
    let hits = search_messages(&env.pool, "отчёт", &filter(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn search_prefix_and_latin_diacritics() {
    let env = TempEnv::new("search-prefix").await;
    seed_account_mailbox(&env.pool, "acc-1").await;

    let id = index_message(
        &env.pool,
        "acc-1",
        1,
        "Документация проекта",
        "Café Team",
        "подробности ниже",
    )
    .await;

    // Префиксный поиск по кириллице и латинице.
    let hits = search_messages(&env.pool, "докум*", &filter(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].message_id, id);

    let hits = search_messages(&env.pool, "cafe", &filter(10))
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "remove_diacritics 2 должен находить café по cafe"
    );

    let hits = search_messages(&env.pool, "ДОК*", &filter(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);

    env.cleanup().await;
}

#[tokio::test]
async fn search_ranks_by_bm25() {
    let env = TempEnv::new("search-bm25").await;
    seed_account_mailbox(&env.pool, "acc-1").await;

    let rare = index_message(&env.pool, "acc-1", 1, "Прочее", "A", "апельсин один раз").await;
    let frequent = index_message(
        &env.pool,
        "acc-1",
        2,
        "апельсин апельсин апельсин",
        "апельсин",
        "апельсин апельсин апельсин апельсин",
    )
    .await;

    let hits = search_messages(&env.pool, "апельсин", &filter(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(
        hits[0].message_id, frequent,
        "более релевантное письмо идёт первым"
    );
    assert!(hits[0].rank <= hits[1].rank);
    assert!(hits.iter().any(|h| h.message_id == rare));

    env.cleanup().await;
}

#[tokio::test]
async fn update_and_delete_remove_stale_index_entries() {
    let env = TempEnv::new("search-update").await;
    seed_account_mailbox(&env.pool, "acc-1").await;
    let repo = MessageRepo::new(env.pool.clone());

    let created = repo
        .create(&new_message("acc-1", "Старый заголовок", "Alice", 1))
        .await
        .unwrap();
    repo.upsert_body(created.id, None, Some("уникальное словоблудие"))
        .await
        .unwrap();

    assert_eq!(
        search_messages(&env.pool, "словоблудие", &filter(10))
            .await
            .unwrap()
            .len(),
        1
    );

    // Обновление темы и отправителя.
    let mut updated = created.clone();
    updated.subject = "Новый заголовок".into();
    updated.from_addr = "[{\"name\":\"Борис\",\"email\":\"b@example.com\"}]".into();
    repo.update(&updated).await.unwrap();
    assert!(search_messages(&env.pool, "Старый", &filter(10))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        search_messages(&env.pool, "Новый", &filter(10))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(search_messages(&env.pool, "Alice", &filter(10))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        search_messages(&env.pool, "Борис", &filter(10))
            .await
            .unwrap()
            .len(),
        1
    );

    // Обновление тела.
    repo.upsert_body(created.id, None, Some("совсем другой текст"))
        .await
        .unwrap();
    assert!(search_messages(&env.pool, "словоблудие", &filter(10))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        search_messages(&env.pool, "другой", &filter(10))
            .await
            .unwrap()
            .len(),
        1
    );

    // Удаление письма.
    assert!(repo.delete(created.id).await.unwrap());
    assert!(search_messages(&env.pool, "другой", &filter(10))
        .await
        .unwrap()
        .is_empty());
    let fts_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(
        fts_count, 0,
        "после удаления в FTS не должно оставаться записей"
    );

    env.cleanup().await;
}

#[tokio::test]
async fn search_filters_by_account_and_mailbox_and_handles_bad_syntax() {
    let env = TempEnv::new("search-filter").await;
    let (_, inbox_a) = seed_account_mailbox(&env.pool, "acc-a").await;
    let (_, inbox_b) = seed_account_mailbox(&env.pool, "acc-b").await;
    let mailboxes = MailboxRepo::new(env.pool.clone());
    let archive_a = mailboxes
        .create(&sample_mailbox("acc-a", "Archive"))
        .await
        .unwrap();

    let a_inbox = index_message(&env.pool, "acc-a", 1, "проект альфа", "A", "текст").await;
    let a_archive = index_message(&env.pool, "acc-a", 2, "проект бета", "A", "текст").await;
    let b_inbox = index_message(&env.pool, "acc-b", 1, "проект гамма", "B", "текст").await;

    let repo = MessageRepo::new(env.pool.clone());
    repo.set_labels(a_inbox, &[inbox_a.id]).await.unwrap();
    repo.set_labels(a_archive, &[archive_a.id]).await.unwrap();
    repo.set_labels(b_inbox, &[inbox_b.id]).await.unwrap();

    let hits = search_messages(
        &env.pool,
        "проект",
        &SearchFilter {
            account_id: Some("acc-a".into()),
            mailbox_id: None,
            limit: 10,
        },
    )
    .await
    .unwrap();
    assert_eq!(hits.len(), 2);

    let hits = search_messages(
        &env.pool,
        "проект",
        &SearchFilter {
            account_id: None,
            mailbox_id: Some(inbox_b.id),
            limit: 10,
        },
    )
    .await
    .unwrap();
    assert_eq!(hits.len(), 1);

    let hits = search_messages(
        &env.pool,
        "проект",
        &SearchFilter {
            account_id: Some("acc-a".into()),
            mailbox_id: Some(archive_a.id),
            limit: 10,
        },
    )
    .await
    .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].message_id, a_archive);

    // Пользовательский ввод с синтаксисом FTS5 не ломает запрос.
    for bad in [
        "\"",
        "AND OR NOT",
        "NEAR(a b)",
        "subject:проект",
        "((",
        "*",
        "- +",
        "'; DROP TABLE messages; --",
    ] {
        let result = search_messages(&env.pool, bad, &filter(10)).await;
        assert!(
            result.is_ok(),
            "запрос {bad:?} не должен падать: {result:?}"
        );
    }

    // Пустой запрос возвращает пустой список без ошибки.
    assert!(search_messages(&env.pool, "   ", &filter(10))
        .await
        .unwrap()
        .is_empty());

    env.cleanup().await;
}
