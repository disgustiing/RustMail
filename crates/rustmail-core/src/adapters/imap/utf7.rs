//! Декодирование modified UTF-7 (RFC 3501 §5.1.3) для отображаемых имён папок.
//! Исходное серверное имя при этом сохраняется отдельно (`remote_key`).

/// Декодирует modified UTF-7 в Unicode. При некорректной последовательности
/// возвращает исходную строку без изменений, чтобы не терять имя папки.
pub fn decode_modified_utf7(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(stripped) = after.strip_prefix('-') {
            out.push('&');
            rest = stripped;
            continue;
        }
        let Some(end) = after.find('-') else {
            // Незавершённая последовательность: оставляем как есть.
            out.push_str(&rest[pos..]);
            return out;
        };
        let chunk = &after[..end];
        match decode_base64_utf16be(chunk) {
            Some(decoded) => {
                out.push_str(&decoded);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[pos..pos + 1 + end + 1]);
                rest = &after[end + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_base64_utf16be(chunk: &str) -> Option<String> {
    let bytes = chunk.as_bytes();
    let mut units = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for &b in bytes {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 16 {
            bits -= 16;
            units.push(((acc >> bits) & 0xFFFF) as u16);
            acc &= (1 << bits) - 1;
        }
    }
    // Остаточные биты должны быть нулевыми (padding).
    if bits > 0 && acc != 0 {
        return None;
    }
    let mut out = String::new();
    for item in char::decode_utf16(units) {
        out.push(item.ok()?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_ampersand() {
        assert_eq!(decode_modified_utf7("INBOX"), "INBOX");
        assert_eq!(decode_modified_utf7("A&-B"), "A&B");
    }

    #[test]
    fn decodes_cyrillic_mailbox() {
        // "Отправленные" в modified UTF-7.
        let encoded = "&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-";
        assert_eq!(decode_modified_utf7(encoded), "Отправленные");
    }

    #[test]
    fn decodes_mixed_name() {
        // "[Gmail]/Отправленные"
        let encoded = "[Gmail]/&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-";
        assert_eq!(decode_modified_utf7(encoded), "[Gmail]/Отправленные");
    }

    #[test]
    fn malformed_sequence_is_preserved() {
        assert_eq!(decode_modified_utf7("Broken&AAAA"), "Broken&AAAA");
        assert_eq!(decode_modified_utf7("Bad&***-Name"), "Bad&***-Name");
    }
}
