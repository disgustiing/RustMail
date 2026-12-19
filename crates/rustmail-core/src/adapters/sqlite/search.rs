//! Полнотекстовый поиск по FTS5 с безопасным построением MATCH-запроса.

use sqlx::{FromRow, SqlitePool};

use crate::adapters::sqlite::map_db_error;
use crate::error::CoreResult;

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SearchHit {
    pub message_id: i64,
    pub rank: f64,
}

#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    pub account_id: Option<String>,
    pub mailbox_id: Option<i64>,
    pub limit: i64,
}

/// Строит безопасный FTS5-запрос из пользовательского ввода.
///
/// Каждое слово превращается в quoted-термин (кавычки внутри удваиваются),
/// поэтому операторы FTS5 (`AND`, `OR`, `NOT`, `NEAR`, `:` и т. п.) не могут
/// сломать синтаксис. Суффикс `*` пользователя включает префиксный поиск.
/// Возвращает `None`, если в строке не осталось ни одного слова.
pub fn build_fts_query(input: &str) -> Option<String> {
    let mut terms = Vec::new();
    for raw in input.split_whitespace() {
        let (word, prefix) = match raw.strip_suffix('*') {
            Some(word) => (word, true),
            None => (raw, false),
        };
        let word = word.trim_matches('"');
        if word.is_empty() {
            continue;
        }
        let escaped = word.replace('"', "\"\"");
        if prefix {
            terms.push(format!("\"{escaped}\"*"));
        } else {
            terms.push(format!("\"{escaped}\""));
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// Ищет письма по индексу и сортирует по BM25 (меньшее значение — выше).
pub async fn search_messages(
    pool: &SqlitePool,
    query: &str,
    filter: &SearchFilter,
) -> CoreResult<Vec<SearchHit>> {
    let Some(fts_query) = build_fts_query(query) else {
        return Ok(Vec::new());
    };
    let limit = if filter.limit > 0 {
        filter.limit.min(500)
    } else {
        50
    };

    sqlx::query_as::<_, SearchHit>(
        "SELECT m.id AS message_id, bm25(messages_fts) AS rank \
         FROM messages_fts \
         JOIN messages m ON m.id = messages_fts.rowid \
         WHERE messages_fts MATCH ?1 \
           AND (?2 IS NULL OR m.account_id = ?2) \
           AND (?3 IS NULL OR EXISTS (SELECT 1 FROM message_labels l \
                                       WHERE l.message_id = m.id AND l.mailbox_id = ?3)) \
         ORDER BY rank, m.id \
         LIMIT ?4",
    )
    .bind(&fts_query)
    .bind(&filter.account_id)
    .bind(filter.mailbox_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|err| map_db_error("полнотекстовый поиск", err))
}
