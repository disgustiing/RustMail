//! Минимальный клиент протокола IMAP4rev1: приветствие, LOGIN, CAPABILITY, LIST, LOGOUT.
//!
//! Пароль передаётся только через уже установленное TLS-соединение и никогда не
//! попадает в тексты ошибок и трассировку.

use std::collections::HashSet;
use std::io::{Read, Write};

use crate::domain::mailbox::{resolve_archive_index, MailboxRole};
use crate::error::{CoreError, CoreResult};
use crate::ports::imap::{FetchFailure, FetchedMessage, RemoteMailbox, SelectedMailbox};

use super::utf7::decode_modified_utf7;

const MAX_LINE: usize = 64 * 1024;
/// Лимит литерала для служебных команд (LIST/SELECT и т.п.).
const MAX_LITERAL: usize = 1024 * 1024;
/// Разумный предел размера одного письма при FETCH (RFC 5322 целиком).
/// Письмо больше этого не сохраняется: оно попадает в `FetchOutcome.failures`,
/// его литерал вычитывается из потока и отбрасывается, остальные письма папки
/// обрабатываются, а курсор за него не продвигается.
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum Status {
    Ok,
    No,
    Bad,
}

struct Reply {
    untagged: Vec<Vec<u8>>,
    status: Status,
}

pub struct Session<S: Read + Write> {
    stream: S,
    tag: u32,
    greeting: Option<String>,
    buf: [u8; 8192],
    pos: usize,
    len: usize,
    idle_tag: Option<String>,
}

pub fn quote(value: &str) -> CoreResult<String> {
    if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(CoreError::Invalid(
            "значение содержит недопустимые символы".into(),
        ));
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    Ok(out)
}

impl<S: Read + Write> Session<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            tag: 0,
            greeting: None,
            buf: [0u8; 8192],
            pos: 0,
            len: 0,
            idle_tag: None,
        }
    }

    pub fn into_inner(self) -> S {
        self.stream
    }

    pub fn stream(&self) -> &S {
        &self.stream
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("a{}", self.tag)
    }

    fn write_line(&mut self, line: &str) -> CoreResult<()> {
        self.stream
            .write_all(line.as_bytes())
            .and_then(|_| self.stream.write_all(b"\r\n"))
            .and_then(|_| self.stream.flush())
            .map_err(|err| CoreError::Connection(format!("ошибка отправки данных: {}", err.kind())))
    }

    fn fill_buf(&mut self) -> CoreResult<()> {
        match self.stream.read(&mut self.buf) {
            Ok(0) => Err(CoreError::Connection("сервер закрыл соединение".into())),
            Ok(n) => {
                self.pos = 0;
                self.len = n;
                Ok(())
            }
            Err(err) => Err(CoreError::Connection(format!(
                "ошибка чтения от сервера: {}",
                err.kind()
            ))),
        }
    }

    fn read_byte(&mut self) -> CoreResult<u8> {
        if self.pos == self.len {
            self.fill_buf()?;
        }
        let byte = self.buf[self.pos];
        self.pos += 1;
        Ok(byte)
    }

    /// Читает ровно `len` байт в `out` (добавляет в конец), использует буфер чтения.
    fn read_exact_into(&mut self, mut len: usize, out: &mut Vec<u8>) -> CoreResult<()> {
        out.try_reserve(len)
            .map_err(|_| CoreError::Protocol("недостаточно памяти для литерала".into()))?;
        while len > 0 {
            if self.pos == self.len {
                self.fill_buf()?;
            }
            let available = self.len - self.pos;
            let take = available.min(len);
            out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            len -= take;
        }
        Ok(())
    }

    /// Вычитывает и отбрасывает `len` байт (слишком большой литерал).
    fn drain_bytes(&mut self, mut len: usize) -> CoreResult<()> {
        while len > 0 {
            if self.pos == self.len {
                self.fill_buf()?;
            }
            let available = self.len - self.pos;
            let take = available.min(len).min(READ_CHUNK);
            self.pos += take;
            len -= take;
        }
        Ok(())
    }

    fn read_raw_line(&mut self) -> CoreResult<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let byte = self.read_byte()?;
            if byte == b'\n' {
                break;
            }
            if line.len() >= MAX_LINE {
                return Err(CoreError::Protocol("слишком длинная строка ответа".into()));
            }
            line.push(byte);
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Ok(line)
    }

    fn read_logical_line(&mut self) -> CoreResult<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let line = self.read_raw_line()?;
            if let Some((prefix_len, literal_len)) = literal_marker(&line) {
                if prefix_len > MAX_LINE || literal_len > MAX_LITERAL {
                    return Err(CoreError::Protocol("слишком большой литерал".into()));
                }
                out.extend_from_slice(&line[..prefix_len]);
                let mut lit = Vec::new();
                self.read_exact_into(literal_len, &mut lit)?;
                out.extend_from_slice(&lit);
            } else {
                out.extend_from_slice(&line);
                return Ok(out);
            }
        }
    }

    /// Читает приветствие сервера (`* OK ...`, `* PREAUTH ...`).
    pub fn read_greeting(&mut self) -> CoreResult<()> {
        let line = self.read_logical_line()?;
        let text = String::from_utf8_lossy(&line).into_owned();
        let upper = text.to_ascii_uppercase();
        if upper.starts_with("* OK") || upper.starts_with("* PREAUTH") {
            self.greeting = Some(text);
            Ok(())
        } else if upper.starts_with("* BYE") {
            Err(CoreError::Connection("сервер отклонил подключение".into()))
        } else {
            Err(CoreError::Protocol(
                "неожиданное приветствие сервера".into(),
            ))
        }
    }

    fn command(&mut self, cmd: &str) -> CoreResult<Reply> {
        let tag = self.next_tag();
        let line = format!("{tag} {cmd}");
        self.write_line(&line)?;
        let prefix = format!("{tag} ");
        let mut untagged = Vec::new();
        loop {
            let line = self.read_logical_line()?;
            let text = String::from_utf8_lossy(&line).into_owned();
            let upper = text.to_ascii_uppercase();
            if let Some(rest) = text.strip_prefix(&prefix) {
                let rest_upper = rest.to_ascii_uppercase();
                let status = if rest_upper.starts_with("OK") {
                    Status::Ok
                } else if rest_upper.starts_with("NO") {
                    Status::No
                } else if rest_upper.starts_with("BAD") {
                    Status::Bad
                } else {
                    return Err(CoreError::Protocol("неожиданный ответ сервера".into()));
                };
                return Ok(Reply { untagged, status });
            }
            if upper.starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
            untagged.push(line);
        }
    }

    /// CAPABILITY до аутентификации; возвращает множество возможностей в верхнем регистре.
    pub fn capabilities(&mut self) -> CoreResult<HashSet<String>> {
        let reply = self.command("CAPABILITY")?;
        if reply.status != Status::Ok {
            return Err(CoreError::Protocol("сервер отклонил CAPABILITY".into()));
        }
        let mut caps = HashSet::new();
        for line in &reply.untagged {
            caps.extend(parse_capability_line(line));
        }
        // Возможности могут быть и в приветствии: `* OK [CAPABILITY ...]`.
        if let Some(greeting) = &self.greeting {
            if let Some(idx) = greeting.to_ascii_uppercase().find("[CAPABILITY ") {
                let rest = &greeting[idx + "[CAPABILITY ".len()..];
                if let Some(end) = rest.find(']') {
                    for word in rest[..end].split_whitespace() {
                        caps.insert(word.to_ascii_uppercase());
                    }
                }
            }
        }
        Ok(caps)
    }

    pub fn starttls(&mut self) -> CoreResult<()> {
        let reply = self.command("STARTTLS")?;
        match reply.status {
            Status::Ok => Ok(()),
            _ => Err(CoreError::Tls(
                "сервер не поддержал STARTTLS; небезопасное соединение не используется".into(),
            )),
        }
    }

    pub fn login(&mut self, username: &str, password: &str) -> CoreResult<()> {
        if self
            .greeting
            .as_deref()
            .is_some_and(|g| g.to_ascii_uppercase().starts_with("* PREAUTH"))
        {
            return Ok(());
        }
        let user = quote(username)?;
        let pass = quote(password)?;
        // Команда с паролем не логируется и не включается в ошибки.
        let reply = self
            .command(&format!("LOGIN {user} {pass}"))
            .map_err(|err| match err {
                CoreError::Protocol(_) => {
                    CoreError::Protocol("некорректный ответ сервера на вход".into())
                }
                other => other,
            })?;
        match reply.status {
            Status::Ok => Ok(()),
            Status::No => Err(CoreError::Authentication(
                "сервер отклонил имя пользователя или пароль".into(),
            )),
            Status::Bad => Err(CoreError::Protocol("сервер не принял команду входа".into())),
        }
    }

    pub fn list_mailboxes(&mut self) -> CoreResult<Vec<RemoteMailbox>> {
        let reply = self.command("LIST \"\" \"*\"")?;
        if reply.status != Status::Ok {
            return Err(CoreError::Protocol("сервер отклонил LIST".into()));
        }
        Ok(parse_list_responses(&reply.untagged))
    }

    pub fn select_mailbox(&mut self, remote_key: &str) -> CoreResult<SelectedMailbox> {
        let quoted = quote(remote_key)?;
        let reply = self.command(&format!("SELECT {quoted}"))?;
        match reply.status {
            Status::Ok => parse_select_responses(&reply.untagged),
            Status::No => Err(CoreError::NotFound(
                "сервер не нашёл выбранную папку".into(),
            )),
            Status::Bad => Err(CoreError::Protocol("сервер отклонил SELECT".into())),
        }
    }

    /// A SEARCH result is only a candidate. Fetch and compare the exact
    /// Message-ID before returning a UID that may be used for deletion.
    fn verified_draft_uid(
        &mut self,
        uid: u32,
        message_id: &str,
        marker: Option<(&str, &str)>,
    ) -> CoreResult<bool> {
        let mut found = Vec::new();
        let mut failures = Vec::new();
        let section = if marker.is_some() {
            "BODY.PEEK[HEADER.FIELDS (MESSAGE-ID X-RUSTMAIL-DRAFT-OPERATION X-RUSTMAIL-DRAFT-CONTENT-SHA256)]"
        } else {
            "BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)]"
        };
        let skipped =
            self.uid_fetch_section(&uid.to_string(), section, &mut found, &mut failures)?;
        if skipped != 0 || !failures.is_empty() || found.len() > 1 {
            return Err(CoreError::Protocol(
                "не удалось проверить идентичность серверного черновика".into(),
            ));
        }
        let Some(message) = found.first() else {
            return Ok(false);
        };
        if message.uid != uid {
            return Err(CoreError::Protocol(
                "сервер вернул другой UID черновика".into(),
            ));
        }
        let actual = mail_parser::MessageParser::new()
            .parse(&message.raw)
            .and_then(|parsed| parsed.message_id().map(str::to_owned));
        let id_matches = actual.as_deref().is_some_and(|actual| {
            actual.trim_matches(['<', '>']) == message_id.trim_matches(['<', '>'])
        });
        if !id_matches {
            return Ok(false);
        }
        let Some((operation_id, fingerprint)) = marker else {
            return Ok(true);
        };
        let header = String::from_utf8_lossy(&message.raw);
        let values = |name: &str| -> Vec<String> {
            header
                .lines()
                .filter_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case(name)
                        .then(|| value.trim().to_string())
                })
                .collect()
        };
        Ok(values("X-RustMail-Draft-Operation") == [operation_id]
            && values("X-RustMail-Draft-Content-SHA256") == [fingerprint])
    }

    fn search_unique_draft_uid(
        &mut self,
        message_id: &str,
        marker: Option<(&str, &str)>,
    ) -> CoreResult<Option<u32>> {
        let quoted = quote(message_id)?;
        let reply = self.command(&format!("UID SEARCH HEADER Message-ID {quoted}"))?;
        if reply.status != Status::Ok {
            return Err(CoreError::Protocol(
                "сервер отклонил поиск черновика по Message-ID".into(),
            ));
        }
        let mut candidates = Vec::new();
        for line in reply.untagged {
            let text = String::from_utf8_lossy(&line);
            let Some(rest) = text.strip_prefix("* SEARCH") else {
                continue;
            };
            for item in rest.split_whitespace() {
                let uid = item.parse::<u32>().map_err(|_| {
                    CoreError::Protocol("некорректный результат поиска черновика".into())
                })?;
                if uid == 0 {
                    return Err(CoreError::Protocol("некорректный UID черновика".into()));
                }
                candidates.push(uid);
                if candidates.len() > 1 {
                    return Err(CoreError::Protocol(
                        "найдено несколько серверных копий черновика; очистка требует проверки"
                            .into(),
                    ));
                }
            }
        }
        let Some(uid) = candidates.first().copied() else {
            return Ok(None);
        };
        if !self.verified_draft_uid(uid, message_id, marker)? {
            return Err(CoreError::Protocol(
                "поиск вернул письмо с другим Message-ID".into(),
            ));
        }
        Ok(Some(uid))
    }

    pub fn locate_draft_copy(
        &mut self,
        remote_key: &str,
        message_id: &str,
    ) -> CoreResult<Option<(u32, u32)>> {
        let selected = self.select_mailbox(remote_key)?;
        let uid = self.search_unique_draft_uid(message_id, None)?;
        Ok(uid.map(|uid| (selected.uid_validity, uid)))
    }

    pub fn locate_draft_copy_verified(
        &mut self,
        remote_key: &str,
        message_id: &str,
        marker: (&str, &str),
    ) -> CoreResult<Option<(u32, u32)>> {
        let selected = self.select_mailbox(remote_key)?;
        let uid = self.search_unique_draft_uid(message_id, Some(marker))?;
        Ok(uid.map(|uid| (selected.uid_validity, uid)))
    }

    pub fn delete_draft_copy(
        &mut self,
        remote_key: &str,
        message_id: &str,
        known_uid: Option<u32>,
        known_uid_validity: Option<u32>,
        allow_search_fallback: bool,
    ) -> CoreResult<bool> {
        let selected = self.select_mailbox(remote_key)?;
        // Always enumerate matching copies. A valid known UID alone does not
        // prove there is no second copy with the same Message-ID.
        let uid = self.search_unique_draft_uid(message_id, None)?;
        let Some(uid) = uid else {
            return Ok(false);
        };
        if !allow_search_fallback
            && (known_uid != Some(uid) || known_uid_validity != Some(selected.uid_validity))
        {
            return Err(CoreError::Protocol(
                "UIDVALIDITY или UID старого черновика не подтверждены".into(),
            ));
        }
        self.delete_messages(&[uid])?;
        Ok(true)
    }

    pub fn delete_draft_copy_verified(
        &mut self,
        remote_key: &str,
        message_id: &str,
        marker: (&str, &str),
        known_uid: Option<u32>,
        known_uid_validity: Option<u32>,
        allow_search_fallback: bool,
    ) -> CoreResult<bool> {
        let selected = self.select_mailbox(remote_key)?;
        let Some(uid) = self.search_unique_draft_uid(message_id, Some(marker))? else {
            return Ok(false);
        };
        if !allow_search_fallback
            && (known_uid != Some(uid) || known_uid_validity != Some(selected.uid_validity))
        {
            return Err(CoreError::Protocol(
                "UIDVALIDITY или UID старого черновика не подтверждены".into(),
            ));
        }
        self.delete_messages(&[uid])?;
        Ok(true)
    }

    /// `APPEND "mailbox" (\Seen) {len}`: загружает готовое MIME-письмо в папку.
    pub fn append_message(
        &mut self,
        remote_key: &str,
        flags: &str,
        raw: &[u8],
    ) -> CoreResult<Option<u32>> {
        let quoted = quote(remote_key)?;
        let tag = self.next_tag();
        let head = format!("{tag} APPEND {quoted} ({flags}) {{{}}}\r\n", raw.len());
        self.stream
            .write_all(head.as_bytes())
            .and_then(|_| self.stream.flush())
            .map_err(|err| {
                CoreError::Connection(format!("ошибка отправки данных: {}", err.kind()))
            })?;
        let line = self.read_logical_line()?;
        let text = String::from_utf8_lossy(&line).into_owned();
        if !text.starts_with('+') {
            if let Some(rest) = text.strip_prefix(&format!("{tag} ")) {
                if rest.to_ascii_uppercase().starts_with("NO") {
                    return Err(CoreError::Protocol("сервер отклонил APPEND".into()));
                }
            }
            return Err(CoreError::Protocol(
                "сервер не принял передачу письма APPEND".into(),
            ));
        }
        self.stream
            .write_all(raw)
            .and_then(|_| self.stream.write_all(b"\r\n"))
            .and_then(|_| self.stream.flush())
            .map_err(|err| {
                CoreError::Connection(format!("ошибка отправки данных: {}", err.kind()))
            })?;
        let prefix = format!("{tag} ");
        loop {
            let reply = self.read_logical_line()?;
            let reply_text = String::from_utf8_lossy(&reply).into_owned();
            if let Some(rest) = reply_text.strip_prefix(&prefix) {
                if rest.to_ascii_uppercase().starts_with("OK") {
                    return Ok(parse_append_uid(rest));
                }
                if rest.to_ascii_uppercase().starts_with("NO") {
                    return Err(CoreError::Protocol("сервер отклонил APPEND".into()));
                }
                return Err(CoreError::Protocol(
                    "неожиданный ответ сервера на APPEND".into(),
                ));
            }
            if reply_text.to_ascii_uppercase().starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
        }
    }

    /// `UID FETCH <range> (UID FLAGS BODY.PEEK[])` с разбором литералов.
    /// `UID FETCH <range> (UID FLAGS BODY.PEEK[])` с разбором литералов.
    ///
    /// Письмо больше `MAX_MESSAGE_BYTES` не обрывает команду и не останавливает
    /// папку: его литерал вычитывается из потока порциями и отбрасывается, а в
    /// `failures` попадает запись с UID (или 0, если UID не удалось найти).
    pub fn uid_fetch(
        &mut self,
        range: &str,
        out: &mut Vec<FetchedMessage>,
        failures: &mut Vec<FetchFailure>,
    ) -> CoreResult<usize> {
        self.uid_fetch_section(range, "BODY.PEEK[]", out, failures)
    }

    fn uid_fetch_section(
        &mut self,
        range: &str,
        section: &str,
        out: &mut Vec<FetchedMessage>,
        failures: &mut Vec<FetchFailure>,
    ) -> CoreResult<usize> {
        let tag = self.next_tag();
        let line = format!("{tag} UID FETCH {range} (UID FLAGS {section})");
        self.write_line(&line)?;
        let prefix = format!("{tag} ");
        let mut skipped = 0usize;
        loop {
            let mut text = Vec::new();
            let mut literal: Option<Vec<u8>> = None;
            let mut oversized = false;
            loop {
                let raw = self.read_raw_line()?;
                if let Some((prefix_len, literal_len)) = literal_marker(&raw) {
                    if prefix_len > MAX_LINE {
                        return Err(CoreError::Protocol("слишком длинная строка ответа".into()));
                    }
                    text.extend_from_slice(&raw[..prefix_len]);
                    if literal_len > MAX_MESSAGE_BYTES {
                        oversized = true;
                        self.drain_bytes(literal_len)?;
                    } else if oversized {
                        self.drain_bytes(literal_len)?;
                    } else {
                        let mut lit = Vec::new();
                        self.read_exact_into(literal_len, &mut lit)?;
                        if literal.is_none() {
                            literal = Some(lit);
                        }
                    }
                } else {
                    if looks_like_broken_literal(&raw) {
                        return Err(CoreError::Protocol("некорректный литерал".into()));
                    }
                    text.extend_from_slice(&raw);
                    break;
                }
            }
            let text_str = String::from_utf8_lossy(&text).into_owned();
            let upper = text_str.to_ascii_uppercase();
            if let Some(rest) = text_str.strip_prefix(&prefix) {
                let rest_upper = rest.to_ascii_uppercase();
                if rest_upper.starts_with("OK") {
                    return Ok(skipped);
                }
                if rest_upper.starts_with("NO") {
                    return Err(CoreError::Protocol("сервер отклонил UID FETCH".into()));
                }
                return Err(CoreError::Protocol("сервер не принял UID FETCH".into()));
            }
            if upper.starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
            if !upper.starts_with("* ") || !upper.contains(" FETCH ") {
                continue;
            }
            if oversized {
                let uid = parse_uid_from_text(&text_str).unwrap_or(0);
                failures.push(FetchFailure {
                    uid,
                    reason: format!(
                        "письмо превышает допустимый размер (лимит {} МБ); будет загружено после увеличения лимита",
                        MAX_MESSAGE_BYTES / (1024 * 1024)
                    ),
                });
                skipped += 1;
                continue;
            }
            match parse_fetch_response(&text_str, literal.as_ref()) {
                Some(msg) => out.push(msg),
                None => skipped += 1,
            }
        }
    }

    /// `UID FETCH 1:* (UID FLAGS)` — UID и флаги всех писем папки без тел.
    pub fn uid_fetch_flags(&mut self) -> CoreResult<Vec<(u32, Vec<String>)>> {
        let tag = self.next_tag();
        self.write_line(&format!("{tag} UID FETCH 1:* (UID FLAGS)"))?;
        let prefix = format!("{tag} ");
        let mut out = Vec::new();
        loop {
            let raw = self.read_raw_line()?;
            if raw.len() > MAX_LINE {
                return Err(CoreError::Protocol("слишком длинная строка ответа".into()));
            }
            let text = String::from_utf8_lossy(&raw).into_owned();
            let upper = text.to_ascii_uppercase();
            if let Some(rest) = text.strip_prefix(&prefix) {
                let rest_upper = rest.to_ascii_uppercase();
                if rest_upper.starts_with("OK") {
                    return Ok(out);
                }
                if rest_upper.starts_with("NO") {
                    return Err(CoreError::Protocol(
                        "сервер отклонил загрузку флагов".into(),
                    ));
                }
                return Err(CoreError::Protocol(
                    "сервер не принял загрузку флагов".into(),
                ));
            }
            if upper.starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
            if !upper.starts_with("* ") || !upper.contains(" FETCH ") {
                continue;
            }
            let uid = parse_uid_from_text(&text).ok_or_else(|| {
                CoreError::Protocol("ответ списка IMAP UID не содержит UID".into())
            })?;
            out.push((uid, parse_flags_from_text(&text, &upper)));
        }
    }

    /// `UID STORE <uid> +FLAGS.SILENT (\Seen)` — помечает одно письмо прочитанным.
    pub fn uid_store_seen(&mut self, uid: u32) -> CoreResult<()> {
        self.uid_store_seen_many(&[uid])
    }

    /// `UID STORE <uid1,uid2,...> +FLAGS.SILENT (\Seen)` для группы UID.
    pub fn uid_store_seen_many(&mut self, uids: &[u32]) -> CoreResult<()> {
        let set = uid_set(uids)?;
        let Some(set) = set else {
            return Ok(());
        };
        let reply = self.command(&format!("UID STORE {set} +FLAGS.SILENT (\\Seen)"))?;
        match reply.status {
            Status::Ok => Ok(()),
            Status::No => Err(CoreError::Protocol(
                "сервер отклонил установку флага \\Seen".into(),
            )),
            Status::Bad => Err(CoreError::Protocol(
                "сервер не принял команду UID STORE".into(),
            )),
        }
    }

    /// Перемещает письма в папку `destination`: `UID MOVE`, если сервер его
    /// поддерживает, иначе `UID COPY` + `\Deleted` + `UID EXPUNGE` (UIDPLUS).
    pub fn move_messages(&mut self, uids: &[u32], destination: &str) -> CoreResult<()> {
        let Some(set) = uid_set(uids)? else {
            return Ok(());
        };
        let dest = quote(destination)?;
        let caps = self.capabilities()?;
        if caps.contains("MOVE") {
            let reply = self.command(&format!("UID MOVE {set} {dest}"))?;
            return match reply.status {
                Status::Ok => Ok(()),
                Status::No => Err(CoreError::Protocol(
                    "сервер отклонил перемещение писем".into(),
                )),
                Status::Bad => Err(CoreError::Protocol(
                    "сервер не принял команду UID MOVE".into(),
                )),
            };
        }
        if !caps.contains("UIDPLUS") {
            return Err(CoreError::Protocol(
                "сервер не поддерживает перемещение писем (MOVE/UIDPLUS)".into(),
            ));
        }
        let copy = self.command(&format!("UID COPY {set} {dest}"))?;
        if copy.status != Status::Ok {
            return Err(CoreError::Protocol(
                "сервер отклонил копирование писем".into(),
            ));
        }
        self.store_deleted_and_expunge(&set)
    }

    /// Постоянно удаляет письма из выбранной папки: `\Deleted` + EXPUNGE.
    pub fn delete_messages(&mut self, uids: &[u32]) -> CoreResult<()> {
        let Some(set) = uid_set(uids)? else {
            return Ok(());
        };
        let caps = self.capabilities()?;
        if !caps.contains("UIDPLUS") {
            // Без UIDPLUS нельзя удалить именно выбранные UID: EXPUNGE вынес бы
            // и письма, удалённые ранее в этой сессии другими окнами.
            return Err(CoreError::Protocol(
                "сервер не поддерживает выборочное удаление (UIDPLUS)".into(),
            ));
        }
        self.store_deleted_and_expunge(&set)
    }

    fn store_deleted_and_expunge(&mut self, set: &str) -> CoreResult<()> {
        let deleted = self.command(&format!("UID STORE {set} +FLAGS.SILENT (\\Deleted)"))?;
        if deleted.status != Status::Ok {
            return Err(CoreError::Protocol(
                "сервер отклонил пометку писем на удаление".into(),
            ));
        }
        let expunge = self.command(&format!("UID EXPUNGE {set}"))?;
        if expunge.status != Status::Ok {
            return Err(CoreError::Protocol(
                "сервер не удалил письма навсегда (UID EXPUNGE)".into(),
            ));
        }
        Ok(())
    }

    pub fn logout(&mut self) {
        let _ = self.command("LOGOUT");
    }

    /// Читает буфер сокета; `Ok(false)` означает, что истёк таймаут чтения и
    /// данных пока нет (для IDLE это нормальное состояние ожидания).
    fn idle_fill_buf(&mut self) -> CoreResult<bool> {
        loop {
            match self.stream.read(&mut self.buf) {
                Ok(0) => {
                    return Err(CoreError::Connection("сервер закрыл соединение".into()));
                }
                Ok(n) => {
                    self.pos = 0;
                    self.len = n;
                    return Ok(true);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(false);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    return Err(CoreError::Connection(format!(
                        "ошибка чтения от сервера: {}",
                        err.kind()
                    )));
                }
            }
        }
    }

    /// Строка ответа с учётом таймаута сокета: `Ok(None)` — таймаут на границе
    /// строки. Начатая строка дочитывается до конца даже после таймаута.
    fn idle_read_line(&mut self) -> CoreResult<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            if self.pos == self.len && !self.idle_fill_buf()? {
                if line.is_empty() {
                    return Ok(None);
                }
                continue;
            }
            let byte = self.buf[self.pos];
            self.pos += 1;
            if byte == b'\n' {
                break;
            }
            if line.len() >= MAX_LINE {
                return Err(CoreError::Protocol("слишком длинная строка ответа".into()));
            }
            line.push(byte);
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Ok(Some(line))
    }

    /// Отправляет `<tag> IDLE` и ждёт продолжения `+`. После успеха сессия
    /// находится в режиме IDLE до `idle_done` или завершения сервером.
    pub fn idle_begin(&mut self) -> CoreResult<()> {
        let tag = self.next_tag();
        let line = format!("{tag} IDLE");
        self.write_line(&line)?;
        let prefix = format!("{tag} ");
        loop {
            let Some(raw) = self.idle_read_line()? else {
                return Err(CoreError::Connection(
                    "сервер не подтвердил переход в IDLE".into(),
                ));
            };
            let text = String::from_utf8_lossy(&raw).into_owned();
            if text.starts_with('+') {
                self.idle_tag = Some(tag);
                return Ok(());
            }
            let upper = text.to_ascii_uppercase();
            if upper.starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
            if text.starts_with(&prefix) {
                if upper.contains(" NO") || upper.contains(" BAD") {
                    return Err(CoreError::Unsupported("сервер отклонил IDLE"));
                }
                return Err(CoreError::Protocol("неожиданный ответ на IDLE".into()));
            }
        }
    }

    /// Ждёт одно событие в режиме IDLE. `Timeout` — данных нет в пределах
    /// таймаута чтения сокета.
    pub fn idle_poll(&mut self) -> CoreResult<IdleEvent> {
        let tag = self
            .idle_tag
            .clone()
            .ok_or_else(|| CoreError::Protocol("IDLE не запущен".into()))?;
        let Some(raw) = self.idle_read_line()? else {
            return Ok(IdleEvent::Timeout);
        };
        let text = String::from_utf8_lossy(&raw).into_owned();
        let upper = text.to_ascii_uppercase();
        if upper.starts_with("* BYE") {
            self.idle_tag = None;
            return Err(CoreError::Connection("сервер закрыл соединение".into()));
        }
        if text.starts_with(&format!("{tag} ")) {
            self.idle_tag = None;
            return Ok(IdleEvent::ServerEnded);
        }
        if is_idle_change_line(&upper) {
            Ok(IdleEvent::Changed)
        } else {
            Ok(IdleEvent::Other)
        }
    }

    /// Завершает IDLE командой `DONE` и дожидается отмеченного ответа.
    pub fn idle_done(&mut self) -> CoreResult<()> {
        let tag = self
            .idle_tag
            .take()
            .ok_or_else(|| CoreError::Protocol("IDLE не запущен".into()))?;
        self.write_line("DONE")?;
        let prefix = format!("{tag} ");
        loop {
            let Some(raw) = self.idle_read_line()? else {
                return Err(CoreError::Connection(
                    "сервер не ответил на завершение IDLE".into(),
                ));
            };
            let text = String::from_utf8_lossy(&raw).into_owned();
            if text.to_ascii_uppercase().starts_with("* BYE") {
                return Err(CoreError::Connection("сервер закрыл соединение".into()));
            }
            if text.starts_with(&prefix) {
                return Ok(());
            }
        }
    }
}

/// Есть ли в наборе возможностей сервера поддержка IDLE (RFC 2177).
pub fn capabilities_support_idle(caps: &std::collections::HashSet<String>) -> bool {
    caps.iter().any(|cap| cap.eq_ignore_ascii_case("IDLE"))
}

/// Событие, полученное во время IDLE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    /// Уведомление об изменении выбранной папки (EXISTS/RECENT/EXPUNGE/FETCH).
    Changed,
    /// Прочий untagged ответ (например, keepalive `* OK Still here`).
    Other,
    /// Сервер сам завершил IDLE отмеченным ответом.
    ServerEnded,
    /// В пределах таймаута чтения данных не было.
    Timeout,
}

fn is_idle_change_line(upper: &str) -> bool {
    let mut parts = upper.split_whitespace();
    if parts.next() != Some("*") {
        return false;
    }
    let Some(count) = parts.next() else {
        return false;
    };
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(
        parts.next(),
        Some("EXISTS" | "RECENT" | "EXPUNGE" | "FETCH")
    )
}

fn parse_select_responses(lines: &[Vec<u8>]) -> CoreResult<SelectedMailbox> {
    let mut uid_validity = 0u32;
    let mut uid_next = 0u32;
    let mut exists = 0u32;
    for line in lines {
        let text = String::from_utf8_lossy(line);
        let upper = text.to_ascii_uppercase();
        if upper.starts_with("* ") && upper.ends_with(" EXISTS") {
            if let Some(n) = upper
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<u32>().ok())
            {
                exists = n;
            }
        }
        if let Some(pos) = upper.find("[UIDVALIDITY ") {
            if let Some(n) = upper[pos + 13..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|v| v.parse::<u32>().ok())
            {
                uid_validity = n;
            }
        }
        if let Some(pos) = upper.find("[UIDNEXT ") {
            if let Some(n) = upper[pos + 9..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|v| v.parse::<u32>().ok())
            {
                uid_next = n;
            }
        }
    }
    if uid_validity == 0 {
        return Err(CoreError::Protocol("сервер не сообщил UIDVALIDITY".into()));
    }
    Ok(SelectedMailbox {
        uid_validity,
        uid_next,
        exists,
    })
}

fn parse_uid_from_text(text: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    let uid_pos = upper.find("UID ")?;
    let after = &upper[uid_pos + 4..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn uid_set(uids: &[u32]) -> CoreResult<Option<String>> {
    if uids.is_empty() {
        return Ok(None);
    }
    if uids.contains(&0) {
        return Err(CoreError::Invalid(
            "UID письма не может быть нулевым".into(),
        ));
    }
    let mut unique: Vec<u32> = uids.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let set = unique
        .iter()
        .map(|uid| uid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Ok(Some(set))
}

fn looks_like_broken_literal(line: &[u8]) -> bool {
    line.last() == Some(&b'}')
        && line.iter().rposition(|&b| b == b'{').is_some_and(|open| {
            let inner = &line[open + 1..line.len() - 1];
            !inner.is_empty() && inner.iter().any(|b| b.is_ascii_digit())
        })
}

fn parse_fetch_response(text: &str, literal: Option<&Vec<u8>>) -> Option<FetchedMessage> {
    let upper = text.to_ascii_uppercase();
    let uid: u32 = parse_uid_from_text(text)?;
    let raw = literal?.clone();
    let flags = parse_flags_from_text(text, &upper);
    Some(FetchedMessage { uid, flags, raw })
}

fn parse_flags_from_text(text: &str, upper: &str) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(pos) = upper.find("FLAGS (") {
        let start = pos + 7;
        if start <= text.len() {
            let rest = &text[start..];
            if let Some(end) = rest.find(')') {
                flags = rest[..end]
                    .split_whitespace()
                    .map(|s| s.trim_start_matches('\\').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
    }
    flags
}

fn literal_marker(line: &[u8]) -> Option<(usize, usize)> {
    if line.last() != Some(&b'}') {
        return None;
    }
    let open = line.iter().rposition(|&b| b == b'{')?;
    let inner = std::str::from_utf8(&line[open + 1..line.len() - 1]).ok()?;
    let digits = inner.strip_suffix('+').unwrap_or(inner);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let len: usize = digits.parse().ok()?;
    Some((open, len))
}

fn parse_capability_line(line: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(line);
    let mut words = text.split_whitespace();
    match words.next() {
        Some(first) if first.eq_ignore_ascii_case("*") => {}
        _ => return Vec::new(),
    }
    match words.next() {
        Some(cmd) if cmd.eq_ignore_ascii_case("CAPABILITY") => {}
        _ => return Vec::new(),
    }
    words.map(|w| w.to_ascii_uppercase()).collect()
}

/// Разбирает untagged-ответы LIST и возвращает папки без дубликатов по `remote_key`.
pub fn parse_list_responses(lines: &[Vec<u8>]) -> Vec<RemoteMailbox> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for line in lines {
        if let Some(mailbox) = parse_list_line(line) {
            if seen.insert(mailbox.remote_key.clone()) {
                result.push(mailbox);
            }
        }
    }
    // Серверы без SPECIAL-USE (например, Mail.ru) не присылают `\Archive`.
    // Безопасный fallback по имени применяется только при однозначном кандидате.
    let items: Vec<(MailboxRole, &str, Option<&str>)> = result
        .iter()
        .map(|m| (m.role, m.name.as_str(), m.delimiter.as_deref()))
        .collect();
    if let Some(index) = resolve_archive_index(&items) {
        result[index].role = MailboxRole::Archive;
    }
    result
}

pub fn parse_list_line(line: &[u8]) -> Option<RemoteMailbox> {
    let mut cursor = Cursor::new(line);
    if !cursor.consume_ci(b"* ") {
        return None;
    }
    if !cursor.consume_ci(b"LIST") {
        return None;
    }
    cursor.skip_spaces();
    if cursor.peek() != Some(b'(') {
        return None;
    }
    cursor.advance(1);
    let attrs_bytes = cursor.take_until(b')')?;
    cursor.advance(1);
    let attrs = String::from_utf8_lossy(attrs_bytes);
    let attrs: Vec<String> = attrs
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    cursor.skip_spaces();
    let delimiter = if cursor.consume_ci(b"NIL") {
        None
    } else {
        let raw = cursor.take_quoted()?;
        Some(String::from_utf8_lossy(raw).into_owned())
    };
    cursor.skip_spaces();
    let raw_name = cursor.take_quoted().unwrap_or_else(|| cursor.rest());
    if raw_name.is_empty() {
        return None;
    }
    let remote_key = String::from_utf8_lossy(raw_name).into_owned();
    let name = decode_modified_utf7(&remote_key);
    let role = role_from_attributes(&attrs, &remote_key);
    Some(RemoteMailbox {
        remote_key,
        name,
        role,
        delimiter,
    })
}

fn parse_append_uid(reply: &str) -> Option<u32> {
    let upper = reply.to_ascii_uppercase();
    let start = upper.find("[APPENDUID ")? + 1;
    let end = upper[start..].find(']')? + start;
    let mut parts = reply[start..end].split_whitespace();
    parts.next()?; // APPENDUID
    parts.next()?; // uidvalidity
    parts.next()?.parse::<u32>().ok()
}

fn role_from_attributes(attrs: &[String], remote_key: &str) -> MailboxRole {
    for attr in attrs {
        let role = match attr.as_str() {
            "\\sent" => Some(MailboxRole::Sent),
            "\\drafts" => Some(MailboxRole::Drafts),
            "\\trash" => Some(MailboxRole::Trash),
            "\\junk" => Some(MailboxRole::Spam),
            "\\archive" => Some(MailboxRole::Archive),
            "\\all" => Some(MailboxRole::All),
            "\\inbox" => Some(MailboxRole::Inbox),
            _ => None,
        };
        if let Some(role) = role {
            return role;
        }
    }
    if remote_key.eq_ignore_ascii_case("INBOX") {
        MailboxRole::Inbox
    } else {
        MailboxRole::Custom
    }
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }

    fn advance(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.buf.len());
    }

    fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    fn skip_spaces(&mut self) {
        while self.peek() == Some(b' ') {
            self.advance(1);
        }
    }

    fn consume_ci(&mut self, expected: &[u8]) -> bool {
        if let Some(slice) = self.buf.get(self.pos..self.pos + expected.len()) {
            if slice.eq_ignore_ascii_case(expected) {
                self.advance(expected.len());
                return true;
            }
        }
        false
    }

    fn take_until(&mut self, end: u8) -> Option<&'a [u8]> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == end {
                return Some(&self.buf[start..self.pos]);
            }
            self.advance(1);
        }
        None
    }

    fn take_quoted(&mut self) -> Option<&'a [u8]> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.advance(1);
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'\\' {
                self.advance(2);
                continue;
            }
            if b == b'"' {
                let value = &self.buf[start..self.pos];
                self.advance(1);
                return Some(value);
            }
            self.advance(1);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }

    #[test]
    fn quotes_escapes() {
        assert_eq!(quote("a\"b\\c").unwrap(), "\"a\\\"b\\\\c\"");
        assert!(quote("bad\r\n").is_err());
    }

    #[test]
    fn parses_simple_list_response() {
        let mb = parse_list_line(&line("* LIST (\\HasNoChildren) \"/\" \"INBOX\"")).unwrap();
        assert_eq!(mb.remote_key, "INBOX");
        assert_eq!(mb.name, "INBOX");
        assert_eq!(mb.role, MailboxRole::Inbox);
        assert_eq!(mb.delimiter.as_deref(), Some("/"));
    }

    #[test]
    fn parses_special_use_attributes() {
        let lines = vec![
            line("* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\""),
            line("* LIST (\\HasNoChildren \\Trash) \"/\" \"Deleted\""),
            line("* LIST (\\Drafts) \"/\" \"Drafts\""),
            line("* LIST (\\Junk) \"/\" \"Spam\""),
            line("* LIST (\\Archive) \"/\" \"Archive\""),
            line("* LIST (\\All) \"/\" \"All Mail\""),
        ];
        let list = parse_list_responses(&lines);
        let roles: Vec<_> = list.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![
                MailboxRole::Sent,
                MailboxRole::Trash,
                MailboxRole::Drafts,
                MailboxRole::Spam,
                MailboxRole::Archive,
                MailboxRole::All,
            ]
        );
    }

    #[test]
    fn role_does_not_depend_on_language_names() {
        let lines = vec![
            line("* LIST () \".\" \"&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-\""),
            line("* LIST () \".\" \"Sent Items\""),
        ];
        let list = parse_list_responses(&lines);
        assert_eq!(list[0].name, "Отправленные");
        assert_eq!(list[0].role, MailboxRole::Custom);
        assert_eq!(list[1].role, MailboxRole::Custom);
    }

    #[test]
    fn special_use_archive_wins_for_nonstandard_name() {
        let lines = vec![
            line("* LIST () \"/\" \"INBOX\""),
            line("* LIST (\\Archive) \"/\" \"Keeper\""),
        ];
        let list = parse_list_responses(&lines);
        assert_eq!(list[1].name, "Keeper");
        assert_eq!(list[1].role, MailboxRole::Archive);
    }

    #[test]
    fn archive_fallback_works_without_special_use_for_english_and_russian_names() {
        let lines = vec![
            line("* LIST () \"/\" \"INBOX\""),
            line("* LIST (\\HasNoChildren) \"/\" \"Archive\""),
            line("* LIST () \"/\" \"Sent\""),
        ];
        let list = parse_list_responses(&lines);
        assert_eq!(list[1].role, MailboxRole::Archive);
        assert_eq!(list[2].role, MailboxRole::Custom);

        let russian = vec![
            line("* LIST () \"/\" \"INBOX\""),
            line("* LIST (\\HasNoChildren) \"/\" \"&BBAEQARFBDgEMg-\""),
        ];
        let list = parse_list_responses(&russian);
        assert_eq!(list[1].name, "Архив");
        assert_eq!(list[1].role, MailboxRole::Archive);
    }

    #[test]
    fn archive_fallback_does_not_pick_system_or_ambiguous_folders() {
        let lines = vec![
            line("* LIST () \"/\" \"INBOX\""),
            line("* LIST () \"/\" \"Trash\""),
            line("* LIST () \"/\" \"Junk\""),
            line("* LIST () \"/\" \"Work/Archive\""),
            line("* LIST () \"/\" \"My stuff\""),
        ];
        let list = parse_list_responses(&lines);
        assert!(list.iter().all(|m| m.role != MailboxRole::Archive));

        let ambiguous = vec![
            line("* LIST () \"/\" \"Archive\""),
            line("* LIST () \"/\" \"Архив\""),
        ];
        let list = parse_list_responses(&ambiguous);
        assert!(list.iter().all(|m| m.role != MailboxRole::Archive));

        let conflicting = vec![line("* LIST (\\Trash) \"/\" \"Archive\"")];
        let list = parse_list_responses(&conflicting);
        assert_eq!(list[0].role, MailboxRole::Trash);
    }

    #[test]
    fn parses_nil_delimiter_and_literal_name() {
        let mb = parse_list_line(&line("* LIST (\\HasChildren) NIL Junk/Label")).unwrap();
        assert_eq!(mb.delimiter, None);
        assert_eq!(mb.remote_key, "Junk/Label");
    }

    #[test]
    fn parses_quoted_name_with_escapes_and_spaces() {
        let mb = parse_list_line(&line("* LIST () \"/\" \"My \\\"Mail\\\"\"")).unwrap();
        assert_eq!(mb.remote_key, "My \\\"Mail\\\"");
        assert_eq!(mb.name, "My \\\"Mail\\\"");
    }

    #[test]
    fn deduplicates_mailboxes_by_remote_key() {
        let lines = vec![
            line("* LIST () \"/\" \"INBOX\""),
            line("* LIST (\\Sent) \"/\" \"INBOX\""),
            line("* LIST () \"/\" \"Work\""),
        ];
        let list = parse_list_responses(&lines);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].role, MailboxRole::Inbox);
    }

    #[test]
    fn ignores_non_list_lines() {
        let lines = vec![
            line("* OK LIST completed"),
            line("* LSUB () \"/\" \"INBOX\""),
            line("* LIST () \"/\" \"Work\""),
        ];
        let list = parse_list_responses(&lines);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].remote_key, "Work");
    }

    #[test]
    fn detects_literal_marker() {
        assert_eq!(literal_marker(b"* LIST () \"/\" {5}"), Some((14, 5)));
        assert_eq!(literal_marker(b"* LIST () \"/\" {5+}"), Some((14, 5)));
        assert_eq!(literal_marker(b"* LIST () \"/\" \"ok\""), None);
    }

    struct ScriptedStream {
        input: std::io::Cursor<Vec<u8>>,
        written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl std::io::Read for ScriptedStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl std::io::Write for ScriptedStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn session_with(
        server: &str,
    ) -> (
        Session<ScriptedStream>,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    ) {
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stream = ScriptedStream {
            input: std::io::Cursor::new(server.as_bytes().to_vec()),
            written: written.clone(),
        };
        (Session::new(stream), written)
    }

    #[test]
    fn login_rejection_maps_to_authentication_error_without_password() {
        let (mut session, written) = session_with(
            "* OK ready\r\n\
             a1 NO [AUTHENTICATIONFAILED] Invalid credentials\r\n",
        );
        session.read_greeting().unwrap();
        let err = session
            .login("user@example.com", "TopSecret!42")
            .unwrap_err();
        assert!(matches!(err, CoreError::Authentication(_)));
        assert!(!err.to_string().contains("TopSecret!42"));
        assert!(!format!("{err:?}").contains("TopSecret!42"));
        // Пароль передаётся серверу только после входа в защищённое соединение.
        let sent = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(sent.starts_with("a1 LOGIN "));
    }

    #[test]
    fn list_with_literal_and_special_use_is_parsed() {
        let (mut session, _written) = session_with(
            "* OK ready\r\n\
             a1 OK Logged in\r\n\
             * LIST (\\HasNoChildren) \"/\" {5}\r\nINBOX\r\n\
             * LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\"\r\n\
             * LIST () \"/\" \"&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-\"\r\n\
             * LIST (\\Trash) NIL \"Trash\"\r\n\
             a2 OK LIST completed\r\n",
        );
        session.read_greeting().unwrap();
        session.login("user", "pass").unwrap();
        let list = session.list_mailboxes().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].remote_key, "INBOX");
        assert_eq!(list[0].role, MailboxRole::Inbox);
        assert_eq!(list[1].role, MailboxRole::Sent);
        assert_eq!(list[2].name, "Отправленные");
        assert_eq!(list[2].remote_key, "&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-");
        assert_eq!(list[2].role, MailboxRole::Custom);
        assert_eq!(list[3].role, MailboxRole::Trash);
        assert_eq!(list[3].delimiter, None);
    }

    #[test]
    fn capability_reads_greeting_and_command_response() {
        let (mut session, _written) = session_with(
            "* OK [CAPABILITY IMAP4rev1 STARTTLS] ready\r\n\
             * CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n\
             a1 OK done\r\n",
        );
        session.read_greeting().unwrap();
        let caps = session.capabilities().unwrap();
        assert!(caps.contains("STARTTLS"));
        assert!(caps.contains("AUTH=PLAIN"));
    }

    #[test]
    fn logout_and_bye_produce_connection_error_on_closed_stream() {
        let (mut session, _written) = session_with("* OK ready\r\n* BYE server shutting down\r\n");
        session.read_greeting().unwrap();
        let err = session.list_mailboxes().unwrap_err();
        assert!(matches!(err, CoreError::Connection(_)));
    }

    #[test]
    fn select_parses_uidvalidity_uidnext_and_exists() {
        let lines = vec![
            b"* 3 EXISTS".to_vec(),
            b"* OK [UIDVALIDITY 42] UIDs valid".to_vec(),
            b"* OK [UIDNEXT 15] predicted next UID".to_vec(),
        ];
        let selected = parse_select_responses(&lines).unwrap();
        assert_eq!(selected.uid_validity, 42);
        assert_eq!(selected.uid_next, 15);
        assert_eq!(selected.exists, 3);
    }

    #[test]
    fn fetch_response_parses_uid_flags_and_literal() {
        let literal = b"Subject: test\r\n\r\nbody".to_vec();
        let text = "* 1 FETCH (UID 77 FLAGS (\\Seen \\Flagged) BODY[] {20} )";
        let parsed = parse_fetch_response(text, Some(&literal)).unwrap();
        assert_eq!(parsed.uid, 77);
        assert_eq!(parsed.flags, vec!["seen", "flagged"]);
        assert_eq!(parsed.raw, literal);
        assert!(parse_fetch_response("* 2 FETCH (UID 78 FLAGS ())", None).is_none());
    }

    #[test]
    fn uid_fetch_reads_literal_and_skips_truncated_response() {
        let raw = b"Subject: test\r\n\r\nbody";
        let mut data = Vec::new();
        data.extend_from_slice(b"* OK ready\r\n");
        data.extend_from_slice(
            format!(
                "* 1 FETCH (UID 10 FLAGS (\\Seen) BODY[] {{{}}}\r\n",
                raw.len()
            )
            .as_bytes(),
        );
        data.extend_from_slice(raw);
        data.extend_from_slice(b")\r\n");
        data.extend_from_slice(b"* 2 FETCH (UID 11 FLAGS ())\r\n");
        data.extend_from_slice(b"a1 OK UID FETCH completed\r\n");
        let (mut session, _written) = session_with(std::str::from_utf8(&data).unwrap());
        session.read_greeting().unwrap();
        let mut out = Vec::new();
        let mut failures = Vec::new();
        let skipped = session.uid_fetch("1:*", &mut out, &mut failures).unwrap();
        assert_eq!(skipped, 1);
        assert!(failures.is_empty());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].uid, 10);
        assert_eq!(out[0].raw, raw);
    }

    #[test]
    fn draft_cleanup_reidentifies_after_uidvalidity_change_and_fetches_header_only() {
        let header = "Message-ID: <draft.test@rustmail.local>\r\n\r\n";
        let server = format!(
            "* OK ready\r\n* OK [UIDVALIDITY 2] new generation\r\na1 OK selected\r\n\
             * SEARCH 7\r\na2 OK searched\r\n\
             * 1 FETCH (UID 7 FLAGS () BODY[HEADER.FIELDS (MESSAGE-ID)] {{{}}}\r\n{}\
             )\r\na3 OK fetched\r\n\
             * CAPABILITY IMAP4rev1 UIDPLUS\r\na4 OK capability\r\n\
             a5 OK stored\r\na6 OK expunged\r\n",
            header.len(),
            header
        );
        let (mut session, written) = session_with(&server);
        session.read_greeting().unwrap();
        assert!(session
            .delete_draft_copy(
                "Drafts",
                "<draft.test@rustmail.local>",
                Some(7),
                Some(1),
                true
            )
            .unwrap());
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(commands.contains("UID FETCH 7 (UID FLAGS BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])"));
        assert!(commands.contains("UID STORE 7 +FLAGS.SILENT"));
        assert!(!commands.contains("BODY.PEEK[]"));
    }

    #[test]
    fn draft_recovery_requires_exact_operation_and_content_marker() {
        let header = "Message-ID: <draft.test@rustmail.local>\r\nX-RustMail-Draft-Operation: operation-1\r\nX-RustMail-Draft-Content-SHA256: digest-1\r\n\r\n";
        let server = format!(
            "* OK ready\r\n* OK [UIDVALIDITY 9] current\r\na1 OK selected\r\n\
             * SEARCH 7\r\na2 OK searched\r\n\
             * 1 FETCH (UID 7 FLAGS () BODY[HEADER.FIELDS (MESSAGE-ID X-RUSTMAIL-DRAFT-OPERATION X-RUSTMAIL-DRAFT-CONTENT-SHA256)] {{{}}}\r\n{}\
             )\r\na3 OK fetched\r\n",
            header.len(), header
        );
        let (mut session, written) = session_with(&server);
        session.read_greeting().unwrap();
        assert_eq!(
            session
                .locate_draft_copy_verified(
                    "Drafts",
                    "<draft.test@rustmail.local>",
                    ("operation-1", "digest-1")
                )
                .unwrap(),
            Some((9, 7))
        );
        assert!(!String::from_utf8(written.lock().unwrap().clone())
            .unwrap()
            .contains("UID STORE"));

        let (mut mismatched, written) = session_with(&server);
        mismatched.read_greeting().unwrap();
        assert!(mismatched
            .locate_draft_copy_verified(
                "Drafts",
                "<draft.test@rustmail.local>",
                ("operation-1", "different-digest")
            )
            .is_err());
        assert!(!String::from_utf8(written.lock().unwrap().clone())
            .unwrap()
            .contains("UID STORE"));
    }

    #[test]
    fn draft_cleanup_rejects_search_hit_with_different_message_id() {
        let header = "Message-ID: <other@rustmail.local>\r\n\r\n";
        let server = format!(
            "* OK ready\r\n* OK [UIDVALIDITY 1] current\r\na1 OK selected\r\n\
             * SEARCH 7\r\na2 OK searched\r\n\
             * 1 FETCH (UID 7 FLAGS () BODY[HEADER.FIELDS (MESSAGE-ID)] {{{}}}\r\n{}\
             )\r\na3 OK fetched\r\n",
            header.len(),
            header
        );
        let (mut session, written) = session_with(&server);
        session.read_greeting().unwrap();
        assert!(session
            .delete_draft_copy(
                "Drafts",
                "<draft.test@rustmail.local>",
                Some(7),
                Some(1),
                true
            )
            .is_err());
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(!commands.contains("UID STORE"));
    }

    #[test]
    fn draft_cleanup_rejects_multiple_search_hits_before_fetch_or_delete() {
        let (mut session, written) = session_with(
            "* OK ready\r\n* OK [UIDVALIDITY 1] current\r\na1 OK selected\r\n\
             * SEARCH 7 8\r\na2 OK searched\r\n",
        );
        session.read_greeting().unwrap();
        assert!(session
            .delete_draft_copy("Drafts", "<draft.test@rustmail.local>", None, None, true)
            .is_err());
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(!commands.contains("UID FETCH"));
        assert!(!commands.contains("UID STORE"));
    }

    #[test]
    fn список_uid_отклоняет_fetch_без_uid() {
        let (mut session, _written) =
            session_with("* OK ready\r\n* 1 FETCH (FLAGS ())\r\na1 OK UID FETCH completed\r\n");
        session.read_greeting().unwrap();
        assert!(session.uid_fetch_flags().is_err());
    }

    #[test]
    fn uid_fetch_drains_oversized_literal_and_reports_failure() {
        let oversized_len = MAX_MESSAGE_BYTES + 1;
        let raw = b"Subject: small\r\n\r\nok";
        let mut data = Vec::with_capacity(oversized_len + 256);
        data.extend_from_slice(b"* OK ready\r\n");
        data.extend_from_slice(
            format!("* 1 FETCH (UID 11 FLAGS () BODY[] {{{oversized_len}}}\r\n").as_bytes(),
        );
        data.resize(data.len() + oversized_len, b'x');
        data.extend_from_slice(b")\r\n");
        data.extend_from_slice(
            format!(
                "* 2 FETCH (UID 10 FLAGS (\\Seen) BODY[] {{{}}}\r\n",
                raw.len()
            )
            .as_bytes(),
        );
        data.extend_from_slice(raw);
        data.extend_from_slice(b")\r\n");
        data.extend_from_slice(b"a1 OK UID FETCH completed\r\n");
        let (mut session, _written) = session_with(std::str::from_utf8(&data).unwrap());
        session.read_greeting().unwrap();
        let mut out = Vec::new();
        let mut failures = Vec::new();
        let skipped = session.uid_fetch("1:*", &mut out, &mut failures).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].uid, 11);
        assert!(failures[0].reason.contains("лимит"));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].uid, 10);
        assert_eq!(out[0].raw, raw);
    }

    #[test]
    fn capabilities_support_idle_checks_any_case() {
        let caps: std::collections::HashSet<String> = ["IMAP4REV1", "IDLE", "STARTTLS"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(capabilities_support_idle(&caps));
        let no_idle: std::collections::HashSet<String> = ["IMAP4REV1", "STARTTLS"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(!capabilities_support_idle(&no_idle));
        let lower: std::collections::HashSet<String> = ["idle".to_string()].into_iter().collect();
        assert!(capabilities_support_idle(&lower));
    }

    #[test]
    fn idle_cycle_reports_notification_and_sends_done() {
        let (mut session, written) = session_with(
            "+ idling\r\n\
             * 5 EXISTS\r\n\
             a1 OK IDLE terminated\r\n\
             a2 OK Logout completed\r\n",
        );
        session.idle_begin().unwrap();
        assert_eq!(session.idle_poll().unwrap(), IdleEvent::Changed);
        session.idle_done().unwrap();
        let sent = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(sent.contains("a1 IDLE\r\n"));
        assert!(sent.contains("DONE\r\n"));
    }

    #[test]
    fn idle_keeps_alive_and_other_lines_are_not_notifications() {
        let (mut session, _written) = session_with(
            "+ idling\r\n\
             * OK Still here\r\n\
             * 3 RECENT\r\n\
             a1 OK bye\r\n",
        );
        session.idle_begin().unwrap();
        assert_eq!(session.idle_poll().unwrap(), IdleEvent::Other);
        assert_eq!(session.idle_poll().unwrap(), IdleEvent::Changed);
        assert_eq!(session.idle_poll().unwrap(), IdleEvent::ServerEnded);
    }

    #[test]
    fn idle_server_ended_is_detected() {
        let (mut session, _written) = session_with("+ idling\r\na1 OK IDLE completed\r\n");
        session.idle_begin().unwrap();
        assert_eq!(session.idle_poll().unwrap(), IdleEvent::ServerEnded);
        // После завершения сервером DONE уже не отправляется: idle_tag сброшен.
        assert!(session.idle_done().is_err());
    }

    #[test]
    fn idle_no_reply_maps_to_unsupported() {
        let (mut session, _written) = session_with("a1 NO IDLE not supported\r\n");
        let err = session.idle_begin().unwrap_err();
        assert!(matches!(err, CoreError::Unsupported(_)));
    }

    #[test]
    fn idle_change_line_classification() {
        assert!(is_idle_change_line("* 12 EXPUNGE"));
        assert!(is_idle_change_line("* 1 FETCH (FLAGS (\\SEEN))"));
        assert!(is_idle_change_line("* 7 EXISTS"));
        assert!(is_idle_change_line("* 2 RECENT"));
        assert!(!is_idle_change_line("* OK Still here"));
        assert!(!is_idle_change_line("* SEARCH 1 2 3"));
        assert!(!is_idle_change_line("+ idling"));
    }
}
