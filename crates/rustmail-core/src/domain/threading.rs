//! Ключ треда: правило из §5 архитектуры.
//!
//! `References[0]` → иначе `In-Reply-To` → иначе нормализованная тема.
//! Функции чистые, поэтому проверяются юнит-тестами без сети и без базы.

/// Префиксы, которые почтовые клиенты навешивают на тему при ответе и пересылке.
const REPLY_PREFIXES: &[&str] = &["re", "fwd", "fw", "aw", "wg", "sv", "antw"];

/// Нормализует тему: убирает префиксы ответа/пересылки и `[tags]`, приводит регистр.
pub fn normalize_subject(subject: &str) -> String {
    let mut rest = subject.trim_start();

    loop {
        let before = rest;
        rest = rest.trim_start();

        // "Re[2]:" / "Re:" / "Fwd :" — префикс может повторяться.
        if let Some(colon) = rest.find(':') {
            let head = rest[..colon].trim_end();
            let (word, bracket_tail) = match head.split_once('[') {
                Some((word, tail)) => (word.trim_end(), Some(tail)),
                None => (head, None),
            };
            let is_prefix = bracket_tail.is_none_or(|tail| tail.ends_with(']'))
                && REPLY_PREFIXES.iter().any(|p| word.eq_ignore_ascii_case(p));
            if is_prefix {
                rest = &rest[colon + 1..];
                continue;
            }
        }

        // "[EXTERNAL] Тема", "[list-id] Тема" — служебные метки в начале темы.
        if rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                rest = &rest[end + 1..];
                continue;
            }
        }

        if rest == before {
            break;
        }
    }

    rest.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Строит ключ треда письма.
pub fn thread_key(references: &[String], in_reply_to: Option<&str>, subject: &str) -> String {
    if let Some(first) = references.iter().map(|r| r.trim()).find(|r| !r.is_empty()) {
        return first.to_string();
    }

    if let Some(parent) = in_reply_to.map(str::trim).filter(|r| !r.is_empty()) {
        return parent.to_string();
    }

    normalize_subject(subject)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_reply_and_forward_prefixes_repeatedly() {
        assert_eq!(
            normalize_subject("Re: Fwd: Re: Отчёт за квартал"),
            "отчёт за квартал"
        );
    }

    #[test]
    fn strips_tag_prefixes() {
        assert_eq!(
            normalize_subject("[EXTERNAL] Re: Счёт на оплату"),
            "счёт на оплату"
        );
    }

    #[test]
    fn handles_marked_prefixes_and_spacing() {
        assert_eq!(normalize_subject("  AW[2]:   Привет   мир "), "привет мир");
        assert_eq!(normalize_subject("Fwd :"), "");
    }

    #[test]
    fn keeps_colons_that_are_not_prefixes() {
        assert_eq!(normalize_subject("Re: План: часть 2"), "план: часть 2");
        assert_eq!(normalize_subject("Важно: завтра"), "важно: завтра");
    }

    #[test]
    fn thread_key_prefers_first_reference() {
        let references = vec!["<root@mail>".to_string(), "<second@mail>".to_string()];
        assert_eq!(
            thread_key(&references, Some("<parent@mail>"), "Re: Тема"),
            "<root@mail>"
        );
    }

    #[test]
    fn thread_key_falls_back_to_in_reply_to_then_subject() {
        assert_eq!(
            thread_key(&[], Some("<parent@mail>"), "Re: Тема"),
            "<parent@mail>"
        );
        assert_eq!(thread_key(&[], Some("   "), "Re: Тема"), "тема");
        assert_eq!(thread_key(&[], None, "Тема"), "тема");
    }
}
